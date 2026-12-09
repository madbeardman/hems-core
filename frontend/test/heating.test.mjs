import test from 'node:test';
import assert from 'node:assert/strict';
import { heatingView } from '../src/model.mjs';
import { readFileSync } from 'node:fs';
const now=Date.parse('2026-12-07T19:00:00Z');
const payload={enabled:true,connection_status:'connected',freshness:'fresh',thermostat_online:true,heating_demand:false,current_temperature_c:20,target_temperature_c:19,operating_mode:'automatic',last_successful_retrieval_at:'2026-12-07T19:00:00Z',polling_interval_seconds:60,request_timeout_seconds:20,next_normal_session:{at:'2026-12-07T22:30:00+00:00',target_c:15}};
test('disabled is hidden; normal current and next targets are distinct',()=>{
 assert.equal(heatingView({enabled:false},now),null);assert.equal(heatingView(null,now),null);
 const v=heatingView(payload,now);
 assert.equal(v.demand,'Off');assert.equal(v.temperature,'20.0°C');assert.equal(v.target,'19.0°C');assert.equal(v.next,'22:30');assert.equal(v.nextTarget,'15.0°C');assert.equal(v.active,false);assert.equal(v.status,'Salus connected');
 assert.equal(heatingView({...payload,heating_demand:true},now).active,true);
});
test('last known and unavailable data are not silently off or fresh',()=>{
 const v=heatingView({...payload,heating_demand:true,connection_status:'unavailable',freshness:'stale'},now);
 assert.equal(v.demand,'On');assert.equal(v.active,false);assert.match(v.detail,/Last-known data/);
 assert.equal(heatingView({...payload,heating_demand:null,current_temperature_c:null,target_temperature_c:null},now).demand,'Unavailable');
 for(const seconds of [45,60,120,3599,3600]) assert.equal(heatingView(payload,now+seconds*1000).freshness,'fresh');
 assert.equal(heatingView(payload,now+3601000).freshness,'stale');
 assert.equal(v.freshness,'last_known');
 assert.equal(v.status,'Salus unavailable');
 assert.equal(heatingView({...payload,polling_interval_seconds:15},now+45000).freshness,'fresh');
 assert.equal(heatingView({...payload,freshness:'stale'},now+45000).freshness,'fresh');
 assert.equal(heatingView(payload,now,true).status,'HEMS connection unavailable');
 assert.match(heatingView({...payload,thermostat_online:false,freshness:'device_offline'},now).status,/offline/);
});
test('tomorrow and override show next normal session rather than guarantee application',()=>{
 const v=heatingView({...payload,operating_mode:'hold',next_normal_session:{at:'2026-12-08T06:40:00Z',target_c:18}},now);
 assert.equal(v.next,'Tomorrow 06:40');assert.equal(v.nextHeading,'Next normal session');assert.equal(v.mode,'Hold');
 const summer=heatingView({...payload,last_successful_retrieval_at:'2027-07-05T20:00:00Z',next_normal_session:{at:'2027-07-06T06:40:00+01:00',target_c:18}},Date.parse('2027-07-05T20:00:00Z'));
 assert.equal(summer.next,'Tomorrow 06:40');
 assert.equal(heatingView({...payload,next_normal_session:null},now).nextTarget,'—');
});
test('overview section placement and cached refresh integration',()=>{
 const html=readFileSync(new URL('../src/index.html',import.meta.url),'utf8');
 const app=readFileSync(new URL('../src/app.mjs',import.meta.url),'utf8');
 assert.ok(html.indexOf('class="live-grid"')<html.indexOf('id="central-heating"'));
 assert.ok(html.indexOf('id="central-heating"')<html.indexOf('id="demand-today"'));
 assert.match(html,/id="central-heating"[^>]*hidden/);assert.match(html,/Thermostat demand, not burner activity|heating demand, not burner activity/);
 assert.match(app,/heating: 15000/);assert.doesNotMatch(app,/setInterval\([^\n]*heatingRender/);
});
