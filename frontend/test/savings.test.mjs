import test from 'node:test';
import assert from 'node:assert/strict';
import { savingsDisplay } from '../src/model.mjs';
import { readFileSync } from 'node:fs';
const report = financial => ({ financial, coverage:{}, energy:{} });
test('savings formats signed GBP, zero, and meaningful percentage only',()=>{
  const value=savingsDisplay(report({actual_import_gbp:0,estimated_no_battery_gbp:.034938225,savings_gbp:.034938225,percentage_reduction:100,standalone_actual_import_gbp:.05}));
  assert.equal(value.actual,'£0.00'); assert.equal(value.counter,'£0.03'); assert.equal(value.delta,'£0.03'); assert.equal(value.percent,'100.0%'); assert.equal(value.standalone,'£0.05'); assert.equal(value.direction,'saving');
  const negative=savingsDisplay(report({actual_import_gbp:1,estimated_no_battery_gbp:0,savings_gbp:-1,percentage_reduction:null}));
  assert.equal(negative.delta,'-£1.00'); assert.equal(negative.direction,'extra'); assert.match(negative.label,/extra cost/); assert.equal(negative.percent,'—');
  const zero=savingsDisplay(report({actual_import_gbp:-.2,estimated_no_battery_gbp:-.2,savings_gbp:0,percentage_reduction:null}));
  assert.equal(zero.direction,'neutral'); assert.equal(zero.delta,'£0.00');
});
test('empty and invalid responses are not displayed as zero savings',()=>{
  assert.equal(savingsDisplay(null),null);assert.equal(savingsDisplay({financial:{}}),null);
  const empty=savingsDisplay(report({actual_import_gbp:null,estimated_no_battery_gbp:null,savings_gbp:null,percentage_reduction:null}));
  assert.equal(empty.delta,'—');assert.equal(empty.direction,'unknown');assert.equal(empty.actual,'—');
});
test('dedicated accessible reporting controls support previous periods and no automatic polling',()=>{
  const html=readFileSync(new URL('../src/index.html',import.meta.url),'utf8');
  const app=readFileSync(new URL('../src/app.mjs',import.meta.url),'utf8');
  assert.match(html,/href="#battery-savings"/);
  for(const period of ['today','week','month','year','all']) assert.match(html,new RegExp(`option value="${period}"`));
  assert.match(html,/id="savings-status"[^>]*role="status"/);
  assert.match(html,/id="savings-coverage"[^>]*aria-label=/);
  assert.match(app,/api\/accounting\/report\?period=/);
  assert.doesNotMatch(app,/setInterval\([^\n]*loadSavings/);
});
test('unchanged non-zero coverage is separately labelled and not treated as independently measured',()=>{
  const html=readFileSync(new URL('../src/index.html',import.meta.url),'utf8');
  const app=readFileSync(new URL('../src/app.mjs',import.meta.url),'utf8');
  assert.match(html,/qualified unchanged numeric states/);
  assert.match(app,/unchanged_nonzero_estimate_seconds/);
  assert.match(app,/unchanged non-zero estimate/);
});

test('mixed accounting methodologies are disclosed beside the coverage status',()=>{
  const app=readFileSync(new URL('../src/app.mjs',import.meta.url),'utf8');
  assert.match(app,/methodology_versions\.length>1/);
  assert.match(app,/Mixed accounting methodology versions/);
});
