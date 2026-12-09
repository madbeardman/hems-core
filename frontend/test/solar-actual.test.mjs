import test from 'node:test';
import assert from 'node:assert/strict';
import { solarActualView } from '../src/model.mjs';
const now=Date.parse('2026-12-08T12:00:00Z');
const forecasts = values=>({forecasts:['fit','hybrid_1','hybrid_2'].map((array,i)=>({array,horizon:'today',target_day:'2026-12-08',entity_id:array,status:'valid',reading:{value:values[i],observed_at:new Date(now-36*3600000).toISOString()}}))});
const item=(actual,covered=3600)=>({actual_kwh:actual,covered_seconds:covered,coverage_percent:50,status:'partial'});
const payload={date:'2026-12-08',mapping_confirmed:true,arrays:{fit:item(1.58),hybrid_1:item(0.4),hybrid_2:item(0.7)},combined:item(2.68),hybrid_dc_to_ac_factors:[0.96]};
test('actuals compare with latest forecast revision and preserve partial status',()=>{
 let r=solarActualView(payload,forecasts([1.6,1,1]),now);
 assert.ok(Math.abs(r.arrays.fit.difference+0.02)<1e-9);assert.equal(r.arrays.fit.partial,true);
 assert.ok(Math.abs(r.combined.percent-2.68/3.6*100)<1e-9);
 r=solarActualView(payload,forecasts([2,1,1]),now);
 assert.ok(Math.abs(r.arrays.fit.difference+0.42)<1e-9);
 assert.equal(r.arrays.fit.actual,1.58);
});
test('zero forecast, zero generation, missing, and midnight rollover',()=>{
 const p={...payload,arrays:{fit:item(0),hybrid_1:item(null,0),hybrid_2:item(0)},combined:item(null,0)};
 const r=solarActualView(p,forecasts([0,0,0]),now);
 assert.equal(r.arrays.fit.actual,0);assert.equal(r.arrays.fit.difference,0);assert.equal(r.arrays.fit.percent,null);
 assert.equal(r.arrays.hybrid_1.actual,null);assert.equal(r.combined.difference,null);assert.equal(r.combined.percent,null);
 assert.equal(solarActualView(payload,forecasts([1,1,1]),Date.parse('2026-12-09T00:00:00Z')).combined.actual,null);
});
