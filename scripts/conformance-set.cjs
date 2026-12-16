#!/usr/bin/env node
// Update one row of docs/plans/engine-separation/CONFORMANCE.csv without touching the others.
//   node scripts/conformance-set.cjs ID status=PASS commit=abc test_path=.. command=.. \
//        result_path=.. environment=.. notes=..
// Only the evidence columns can be set; id/milestone/priority/title/acceptance are fixed.
'use strict';
const fs = require('fs');
const path = require('path');
const file = path.join(__dirname, '..', 'docs', 'plans', 'engine-separation', 'CONFORMANCE.csv');
const [id, ...pairs] = process.argv.slice(2);
const editable = ['status', 'commit', 'test_path', 'command', 'result_path', 'environment', 'notes'];
const statuses = ['NOT_RUN', 'PASS', 'FAIL', 'BLOCKED', 'APPROVED_WAIVER'];

function parse(text) {
  const rows = [];
  let row = [];
  let field = '';
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') { field += '"'; i++; }
      else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"') quoted = true;
    else if (c === ',') { row.push(field); field = ''; }
    else if (c === '\n' || c === '\r') {
      if (c === '\r' && text[i + 1] === '\n') i++;
      row.push(field); rows.push(row); row = []; field = '';
    } else field += c;
  }
  if (field || row.length) { row.push(field); rows.push(row); }
  return rows;
}
const cell = (v) => (/[",\r\n]/.test(v) ? `"${v.replace(/"/g, '""')}"` : v);

const raw = fs.readFileSync(file, 'utf8');
const bom = raw.startsWith('﻿') ? '﻿' : '';
const rows = parse(raw.slice(bom.length));
const header = rows[0];
const row = rows.find((r) => r[0] === id);
if (!row) throw new Error(`no row ${id}`);
for (const pair of pairs) {
  const eq = pair.indexOf('=');
  const key = pair.slice(0, eq);
  const value = pair.slice(eq + 1);
  if (!editable.includes(key)) throw new Error(`column ${key} is not editable`);
  if (key === 'status' && !statuses.includes(value)) throw new Error(`bad status ${value}`);
  row[header.indexOf(key)] = value;
}
fs.writeFileSync(file, bom + rows.map((r) => r.map(cell).join(',')).join('\n') + '\n');
console.log(`${id}: ${row[header.indexOf('status')]}`);
