#!/usr/bin/env node
// Production (normal, non-dev, non-build) dependency closure of workspace packages, from
// `cargo metadata --format-version 1` (resolve graph: feature unification included).
// Usage: cargo metadata --format-version 1 [--no-default-features --features ..] > m.json
//        node scripts/dep-closure.cjs m.json [package ...] [--forbid a,b,c]
// A forbidden name ending in `*` is a prefix (`axiom-plugin-*`).
// Exit 1 if a listed package's closure contains a forbidden package (of the workspace or not).
'use strict';
const fs = require('fs');
const args = process.argv.slice(2);
const file = args.shift();
let forbid = [];
const roots = [];
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--forbid') forbid = args[++i].split(',').filter(Boolean);
  else roots.push(args[i]);
}
const meta = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
const members = new Set(meta.workspace_members);
const byId = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const nameOf = (id) => byId.get(id).name;
const workspace = meta.packages.filter((p) => members.has(p.id));
const closure = (rootId) => {
  const seen = new Set();
  const stack = [rootId];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const d of nodes.get(id).deps) {
      if (d.dep_kinds.some((k) => k.kind === null)) stack.push(d.pkg);
    }
  }
  seen.delete(rootId);
  return seen;
};
let failed = false;
const selected = roots.length ? workspace.filter((p) => roots.includes(p.name)) : workspace;
for (const p of selected) {
  const c = closure(p.id);
  const ws = [...c].filter((id) => members.has(id)).map(nameOf).sort();
  const forbidden = (n) =>
    forbid.some((f) => (f.endsWith("*") ? n.startsWith(f.slice(0, -1)) : n === f));
  const bad = [...c].map(nameOf).filter(forbidden).sort();
  console.log(`${p.name}: ${c.size} crates; workspace: [${ws.join(', ')}]${bad.length ? `  FORBIDDEN: ${bad.join(', ')}` : ''}`);
  if (bad.length) failed = true;
}
process.exit(failed ? 1 : 0);
