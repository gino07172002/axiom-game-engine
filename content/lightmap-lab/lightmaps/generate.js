// Regenerates the lightmap-lab test assets: `node generate.js` from this folder.
// room.hdr: 256x256 Radiance RGBE (uncompressed) baked-indirect atlas — warm (u = 0) to cool
// (u = 1), brighter toward v = 0, a soft contact shadow at the centre and a white marker at the
// atlas uv (0,0) corner. night.hdr and lamp.hdr (64x64) are light groups of their own, added as
// layers with the weights "night" and "lamp": faint blue light from v = 0, and two warm pools of
// light at (0.25, 0.5) and (0.75, 0.5). ../panel.glb: a 2x2 m wall quad (+Z facing) whose TEXCOORD_0 tiles 4x
// and whose TEXCOORD_1 spans the unit square (glTF v down), so the lightmap must use UV1.
const fs = require('fs');
const path = require('path');

function rgbe(r, g, b) {
  const v = Math.max(r, g, b);
  if (v < 1e-32) return [0, 0, 0, 0];
  const e = Math.floor(Math.log2(v)) + 1;
  const f = 256 / Math.pow(2, e);
  return [Math.min(255, Math.floor(r * f)), Math.min(255, Math.floor(g * f)), Math.min(255, Math.floor(b * f)), e + 128];
}
function write(name, size, light) {
  const parts = [Buffer.from(`#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y ${size} +X ${size}\n`, 'ascii')];
  for (let y = 0; y < size; y++) {
    const row = Buffer.alloc(size * 4);
    for (let x = 0; x < size; x++) {
      const p = rgbe(...light((x + 0.5) / size, (y + 0.5) / size));
      // An uncompressed scanline must not start like a new-style RLE marker (2, 2, …).
      if (x === 0 && p[0] === 2 && p[1] === 2) p[0] = 3;
      row.set(p, x * 4);
    }
    parts.push(row);
  }
  fs.writeFileSync(path.join(__dirname, name), Buffer.concat(parts));
}
write('room.hdr', 256, (u, v) => {
  const lift = 1.15 - 0.5 * v;
  let r = (1.7 * (1 - u) + 0.3 * u) * lift, g = (1.05 * (1 - u) + 0.55 * u) * lift, b = (0.5 * (1 - u) + 1.4 * u) * lift;
  const d = Math.hypot(u - 0.5, v - 0.5);
  const ao = 0.12 + 0.88 * Math.min(1, Math.max(0, (d - 0.06) / 0.16));
  r *= ao; g *= ao; b *= ao;
  if (u < 0.08 && v < 0.08) r = g = b = 3.0;
  return [r, g, b];
});
write('night.hdr', 64, (u, v) => [0.05, 0.08, 0.16].map((c) => c * (1.2 - v)));
write('lamp.hdr', 64, (u, v) => {
  const d = Math.min(Math.hypot(u - 0.25, v - 0.5), Math.hypot(u - 0.75, v - 0.5));
  const pool = 1.6 / (1 + Math.pow(d / 0.12, 2)) + 0.05;
  return [1, 0.72, 0.42].map((c) => c * pool);
});

const f32 = (a) => Buffer.from(new Float32Array(a).buffer);
const pos = f32([-1, -1, 0, 1, -1, 0, 1, 1, 0, -1, 1, 0]);
const nrm = f32([0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1]);
const uv0 = f32([0, 4, 4, 4, 4, 0, 0, 0]);
const uv1 = f32([0, 1, 1, 1, 1, 0, 0, 0]);
const idx = Buffer.from(new Uint16Array([0, 1, 2, 0, 2, 3]).buffer);
const views = [pos, nrm, uv0, uv1, idx];
let offset = 0;
const bufferViews = views.map((b, i) => {
  const v = { buffer: 0, byteOffset: offset, byteLength: b.length, target: i < 4 ? 34962 : 34963 };
  offset += b.length;
  return v;
});
const bin = Buffer.concat(views);
const gltf = {
  asset: { version: '2.0', generator: 'axiom lightmap-lab generate.js' },
  scene: 0,
  scenes: [{ nodes: [0] }],
  nodes: [{ mesh: 0, name: 'panel' }],
  meshes: [{ name: 'panel', primitives: [{ attributes: { POSITION: 0, NORMAL: 1, TEXCOORD_0: 2, TEXCOORD_1: 3 }, indices: 4, material: 0 }] }],
  materials: [{ name: 'plaster', pbrMetallicRoughness: { baseColorFactor: [0.82, 0.8, 0.78, 1], metallicFactor: 0, roughnessFactor: 1 } }],
  buffers: [{ byteLength: bin.length }],
  bufferViews,
  accessors: [
    { bufferView: 0, componentType: 5126, count: 4, type: 'VEC3', min: [-1, -1, 0], max: [1, 1, 0] },
    { bufferView: 1, componentType: 5126, count: 4, type: 'VEC3' },
    { bufferView: 2, componentType: 5126, count: 4, type: 'VEC2' },
    { bufferView: 3, componentType: 5126, count: 4, type: 'VEC2' },
    { bufferView: 4, componentType: 5123, count: 6, type: 'SCALAR' },
  ],
};
const pad = (b, fill) => Buffer.concat([b, Buffer.alloc((4 - (b.length % 4)) % 4, fill)]);
const json = pad(Buffer.from(JSON.stringify(gltf)), 0x20);
const body = pad(bin, 0);
const header = Buffer.alloc(12);
header.write('glTF', 0, 'ascii');
header.writeUInt32LE(2, 4);
header.writeUInt32LE(12 + 8 + json.length + 8 + body.length, 8);
const chunk = (b, type) => { const h = Buffer.alloc(8); h.writeUInt32LE(b.length, 0); h.write(type, 4, 'ascii'); return Buffer.concat([h, b]); };
fs.writeFileSync(path.join(__dirname, '..', 'panel.glb'), Buffer.concat([header, chunk(json, 'JSON'), chunk(body, 'BIN\0')]));
