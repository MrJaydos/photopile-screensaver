// Generates src-tauri/icons/source.png (1024², a small pile of prints) with no
// dependencies; `npx tauri icon` then produces every platform size + .ico/.icns.
import { writeFileSync } from "node:fs";
import { deflateSync } from "node:zlib";

const N = 1024, SS = 3; // supersampling per axis
const cards = [ // cx, cy, w, h, rotation(deg), photo colours top→bottom
  { cx: 430, cy: 470, w: 560, h: 640, r: -14, c1: [253, 160, 133], c2: [246, 211, 101] },
  { cx: 600, cy: 520, w: 560, h: 640, r: 11, c1: [102, 166, 255], c2: [137, 247, 254] },
  { cx: 512, cy: 560, w: 600, h: 690, r: -2, c1: [67, 233, 123], c2: [56, 249, 215] },
];
const px = new Float64Array(N * N * 4);
function sample(x, y) {
  let col = null, shade = 0;
  for (const c of cards) {
    const a = (c.r * Math.PI) / 180, dx = x - c.cx, dy = y - c.cy;
    const u = dx * Math.cos(a) + dy * Math.sin(a), v = -dx * Math.sin(a) + dy * Math.cos(a);
    // soft shadow of this card (offset down-right) darkens what's below
    const su = u - 10, sv = v - 22;
    const sd = Math.max(Math.abs(su) - c.w / 2, Math.abs(sv) - c.h / 2);
    if (col && sd < 30) shade = Math.max(shade, 0.35 * Math.min(1, (30 - sd) / 30));
    if (Math.abs(u) <= c.w / 2 && Math.abs(v) <= c.h / 2) {
      shade = 0;
      const b = c.w * 0.06, top = -c.h / 2 + b, bottom = c.h / 2 - b * 3.4;
      if (Math.abs(u) < c.w / 2 - b && v > top && v < bottom) {
        const t = (v - top) / (bottom - top);
        let rgb = c.c1.map((k, i) => k + (c.c2[i] - k) * t);
        // sun + hill
        if (Math.hypot(u + c.w * 0.12, v - (top + (bottom - top) * 0.28)) < c.w * 0.1) rgb = rgb.map((k) => k + (255 - k) * 0.55);
        if (v > top + (bottom - top) * (0.68 + 0.1 * Math.sin(u / c.w * 6))) rgb = rgb.map((k) => k * 0.8);
        col = rgb;
      } else col = [250, 248, 243];
    }
  }
  if (!col) return [0, 0, 0, 0];
  return [...col.map((k) => k * (1 - shade)), 255];
}
for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) {
  const acc = [0, 0, 0, 0];
  for (let sy = 0; sy < SS; sy++) for (let sx = 0; sx < SS; sx++) {
    const s = sample(x + (sx + 0.5) / SS, y + (sy + 0.5) / SS);
    for (let i = 0; i < 3; i++) acc[i] += s[i] * s[3] / 255; acc[3] += s[3];
  }
  const o = (y * N + x) * 4, a = acc[3] / (SS * SS);
  for (let i = 0; i < 3; i++) px[o + i] = a > 0 ? acc[i] / (acc[3] / 255) : 0;
  px[o + 3] = a;
}
const raw = Buffer.alloc(N * (N * 4 + 1));
for (let y = 0; y < N; y++) { raw[y * (N * 4 + 1)] = 0; for (let i = 0; i < N * 4; i++) raw[y * (N * 4 + 1) + 1 + i] = Math.round(px[y * N * 4 + i]); }
const crcT = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
const crc = (b) => { let c = 0xffffffff; for (const x of b) c = crcT[(c ^ x) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(N, 0); ihdr.writeUInt32BE(N, 4); ihdr[8] = 8; ihdr[9] = 6;
writeFileSync(process.argv[2] ?? "src-tauri/icons/source.png", Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]));
