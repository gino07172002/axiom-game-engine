#!/usr/bin/env node
// Compare two engine-sep-golden.ps1 summaries: every case must exist in both, be ok, and
// have the same state_hash. Exit 1 on any difference.
//   node scripts/engine-sep-golden-diff.cjs BASE/summary.json NEW/summary.json
'use strict';
const fs = require('fs');
const read = (f) => JSON.parse(fs.readFileSync(f, 'utf8').replace(/^﻿/, '')).cases;
const [a, b] = process.argv.slice(2).map(read);
let differences = 0;
for (const name of new Set([...Object.keys(a), ...Object.keys(b)])) {
  const x = a[name];
  const y = b[name];
  if (!x || !y || x.ok !== true || y.ok !== true || x.state_hash !== y.state_hash) {
    differences++;
    console.log(`DIFF ${name}: base ${x ? `${x.ok} ${x.state_hash}` : 'missing'} new ${y ? `${y.ok} ${y.state_hash}` : 'missing'}`);
  }
}
console.log(`${Object.keys(a).length} base cases, ${differences} differences`);
process.exit(differences ? 1 : 0);
