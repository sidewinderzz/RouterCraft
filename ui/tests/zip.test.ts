// Zip reader tests: good zips come out whole, anything else is an error that says why.
// Run: npm test
import assert from "node:assert/strict";
import { crc32 as nodeCrc, deflateRawSync } from "node:zlib";
import { crc32, unzip } from "../src/project/unzip.ts";

const enc = new TextEncoder(), dec = new TextDecoder();
let n = 0;
const test = async (name: string, fn: () => unknown) => { await fn(); n++; console.log(`ok  ${name}`); };

type Part = { name: string | Uint8Array; text?: string; bytes?: Uint8Array; stored?: boolean; flags?: number; method?: number; size?: number; csize?: number; crc?: number };
/** A small zip writer. The odd fields lie about one file, the way a broken or hostile zip would. */
function zip(parts: Part[], end: { count?: number; at?: number } = {}): Uint8Array {
  const out: Buffer[] = [], central: Buffer[] = [];
  let at = 0;
  for (const p of parts) {
    const name = Buffer.from(typeof p.name === "string" ? enc.encode(p.name) : p.name);
    const data = p.bytes ?? enc.encode(p.text ?? "");
    const packed = p.stored ? Buffer.from(data) : deflateRawSync(data);
    const method = p.method ?? (p.stored ? 0 : 8);
    const crc = p.crc ?? nodeCrc(data), csize = p.csize ?? packed.length, size = p.size ?? data.length, flags = p.flags ?? 0;
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(flags, 6);
    local.writeUInt16LE(method, 8);
    // With flag 8 the sizes come after the data; only the list at the end has them.
    if (!(flags & 8)) [crc, csize, size].forEach((v, i) => local.writeUInt32LE(v, 14 + 4 * i));
    local.writeUInt16LE(name.length, 26);
    const c = Buffer.alloc(46);
    c.writeUInt32LE(0x02014b50, 0);
    c.writeUInt16LE(flags, 8);
    c.writeUInt16LE(method, 10);
    [crc, csize, size].forEach((v, i) => c.writeUInt32LE(v, 16 + 4 * i));
    c.writeUInt16LE(name.length, 28);
    c.writeUInt32LE(at, 42);
    central.push(c, name);
    out.push(local, name, packed);
    at += 30 + name.length + packed.length;
  }
  const dir = Buffer.concat(central), e = Buffer.alloc(22);
  e.writeUInt32LE(0x06054b50, 0);
  e.writeUInt16LE(end.count ?? parts.length, 10);
  e.writeUInt32LE(dir.length, 12);
  e.writeUInt32LE(end.at ?? at, 16);
  return new Uint8Array(Buffer.concat([...out, dir, e]));
}
const job = "G21 G90\n" + "G1 X10 Y10 F800\nG1 X0 Y0\n".repeat(400);

await test("the checksum is the one zips use", () => {
  assert.equal(crc32(enc.encode("123456789")), 0xcbf43926);
  assert.equal(crc32(new Uint8Array()), 0);
});

await test("stored and packed files come out in the archive's order", async () => {
  const f = await unzip(zip([{ name: "folder/", stored: true }, { name: "folder/2.nc", text: job }, { name: "1.nc", text: "G0 X0\n", stored: true }, { name: "empty.txt" }, { name: "3.nc", text: job, flags: 8 }]));
  assert.deepEqual(f.map((x) => [x.name, dec.decode(x.bytes)]), [["folder/2.nc", job], ["1.nc", "G0 X0\n"], ["empty.txt", ""], ["3.nc", job]]);
});

await test("file names: UTF-8, and what an old PC wrote", async () => {
  const f = await unzip(zip([{ name: "tablón.nc", text: "x" }, { name: new Uint8Array([0x62, 0x6f, 0xee, 0x74, 0x65, 0x2e, 0x6e, 0x63]), text: "y" }]));
  assert.deepEqual(f.map((x) => x.name), ["tablón.nc", "boîte.nc"]);
});

await test("a zip RouterCraft can't read says why", async () => {
  const bad = async (z: Uint8Array, why: RegExp) => assert.rejects(unzip(z), (e: Error) => (assert.match(e.message, why), true));
  await bad(enc.encode("G0 X0\n".repeat(20)), /isn't a zip file/);
  await bad(new Uint8Array(), /isn't a zip file/);
  await bad(zip([{ name: "a.nc", text: job, flags: 1 }]), /a\.nc: this zip has a password/);
  await bad(zip([{ name: "a.nc", text: job, method: 9 }]), /a\.nc: this zip is packed in a way/);
  await bad(zip([{ name: "a.nc", text: job, size: 0xffffffff }]), /very large files/);
  await bad(zip([{ name: "a.nc", text: job }], { count: 0xffff }), /very large files/);
  await bad(zip([{ name: "a.nc", text: job }], { count: 6000 }), /6000 files/);
  await bad(zip([{ name: "a.nc", text: job }], { at: 5 }), /damaged/);
  await bad(zip([{ name: "a.nc", text: job, crc: 1 }]), /a\.nc is damaged/);
  const cut = zip([{ name: "a.nc", text: job }]);
  await bad(cut.slice(0, cut.length - 30), /isn't a zip file|cut off/);
});

await test("a zip that unpacks to more than it says is stopped", async () => {
  const big = new Uint8Array(20_000_000);
  await assert.rejects(unzip(zip([{ name: "bomb.nc", bytes: big, size: 1000 }])), /bomb\.nc is damaged/);
  const huge = Array.from({ length: 4 }, (_, i) => ({ name: `${i}.nc`, text: "x", size: 100 * 1024 * 1024 }));
  await assert.rejects(unzip(zip(huge)), /more than 300 MB/);
});

await test("no damaged zip gives a wrong file: every changed byte is noticed or doesn't matter", async () => {
  const good = zip([{ name: "a.nc", text: job }, { name: "b.nc", text: "G0 X1\nG0 X2\n", stored: true }]);
  let x = 1;
  const rnd = (m: number) => ((x = (x * 48271) % 2147483647), x % m);
  let refused = 0;
  for (let i = 0; i < 1500; i++) {
    const z = good.slice();
    for (let k = 0; k <= rnd(3); k++) z[rnd(z.length)] = rnd(256);
    try {
      for (const f of await unzip(z)) assert.ok([job, "G0 X1\nG0 X2\n"].includes(dec.decode(f.bytes)), `${f.name} came out changed`);
    } catch (e) {
      if ((e as Error).name === "AssertionError") throw e;
      assert.match((e as Error).message, /zip/, "says it is about the zip");
      refused++;
    }
  }
  assert.ok(refused > 500);
});

console.log(`${n} tests passed`);
