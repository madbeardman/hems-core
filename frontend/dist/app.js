/* Built by frontend/scripts/build.mjs; edit frontend/src instead. */
export const finite = value => typeof value === 'number' && Number.isFinite(value);
export function power(value) {
  if (!finite(value)) return '—';
  return Math.abs(value) >= 1000 ? `${(value / 1000).toFixed(2)} kW` : `${Math.round(value)} W`;
}
export function reading(source, now = Date.now()) {
  if (!source) return { value: null, note: 'Unavailable' };
  if (source.status === 'assumed_zero') return { value: 0, note: 'Assumed zero · source unavailable' };
  if (source.status === 'older_report_accepted_via_group') {
    const f = source.freshness, activity = f?.activity_source;
    const stamp = Date.parse(activity?.observed_at), fetched = Date.parse(f?.fetched_at), observed = Date.parse(source.reading?.observed_at);
    const recent = t => Number.isFinite(t) && now - t <= 300000 && t - now <= 30000;
    const valid = source.entity_id === 'sensor.solis_s6_gr1p_active_power'
      && f?.policy === 'recent_confirmed_fit_inverter_activity'
      && activity?.entity_id === 'sensor.solis_s6_gr1p_dc_voltage_1'
      && activity.status === 'fresh' && activity.role === 'same_fit_inverter_activity_not_ac_measurement'
      && recent(stamp) && recent(fetched) && Number.isFinite(observed) && observed - now <= 30000
      && source.reading?.unit === 'W' && finite(source.reading?.value) && source.reading.value >= 0;
    return { value: valid ? source.reading.value : null, note: valid ? 'Older FIT AC report · accepted using recent activity from the FIT inverter.' : 'FIT activity is unverified or out of date' };
  }
  const held = ['unchanged', 'derived_unchanged'].includes(source.status) || source.state_quality === 'unchanged' || source.includes_unchanged_states === true;
  if (held) {
    const fetched = Date.parse(source.fetched_at), observed = Date.parse(source.reading?.observed_at ?? source.reading?.observed_from);
    const valid = source.retrieval_status === 'retrieved' && Number.isFinite(fetched) && now - fetched <= 300000 && fetched - now <= 30000 && Number.isFinite(observed) && observed - now <= 30000 && finite(source.reading?.value);
    return { value: valid ? source.reading.value : null, note: valid ? 'Unchanged HA state · older report' : 'Retrieval unavailable or out of date' };
  }
  if (!['valid', 'derived', 'estimated_with_assumed_zero'].includes(source.status)) return { value: null, note: humanStatus(source.status) };
  const value = source.reading?.value;
  const time = source.reading?.observed_at ?? source.reading?.observed_from;
  const stamp = Date.parse(time);
  if (!Number.isFinite(stamp) || now - stamp > 300000 || stamp - now > 30000) return { value: null, note: 'Report is out of date' };
  return { value: finite(value) ? value : null, note: source.status === 'estimated_with_assumed_zero' ? 'Estimate · solar assumed zero' : source.status === 'derived' ? 'Calculated' : 'Reported by sensor' };
}
export function solarEstimate(payload, now = Date.now()) {
  const fetched = Date.parse(payload?.fetched_at);
  if (!finite(payload?.solar_total_w) || !Number.isFinite(fetched) || now - fetched > 300000 || fetched - now > 30000) return null;
  for (const key of ['fit_pv', 'hybrid_pv_1', 'hybrid_pv_2']) {
    if (payload[key]?.status === 'older_report_accepted_via_group' && !finite(reading(payload[key], now).value)) return null;
  }
  return payload.solar_total_w;
}
export function humanStatus(status) {
  return ({ stale: 'Report is out of date', unpublished: 'Not published yet', not_configured: 'Not configured', unavailable: 'Unavailable', unavailable_state: 'Sensor unavailable', unknown_state: 'Sensor state unknown', invalid_state: 'Invalid sensor state', ha_timeout: 'Home Assistant timeout', ha_connection_failed: 'Home Assistant connection failed', unchanged: 'Unchanged HA state', incomplete_sources: 'Some readings unavailable', invalid_balance: 'Inconsistent readings', timestamp_skew: 'Readings not aligned', mapping_unverified: 'Mapping needs confirmation' })[status] ?? 'Unavailable';
}
export function intervals(feed) {
  if (!feed?.data || !Array.isArray(feed.data.intervals)) return [];
  return feed.data.intervals.filter(r => finite(r.value_inc_vat) && Number.isFinite(Date.parse(r.start)) && Date.parse(r.end) - Date.parse(r.start) === 1800000);
}
const londonDateFormat = new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', year: 'numeric', month: '2-digit', day: '2-digit' });
export function londonDateKey(value) {
  const parts = londonDateFormat.formatToParts(new Date(value));
  const part = type => parts.find(p => p.type === type).value;
  return `${part('year')}-${part('month')}-${part('day')}`;
}
export function dayRates(feed, offset, now = Date.now()) {
  const [year, month, day] = londonDateKey(now).split('-').map(Number);
  const target = new Date(Date.UTC(year, month - 1, day + offset)).toISOString().slice(0, 10);
  return intervals(feed).filter(r => londonDateKey(r.start) === target);
}
export function currentRate(feed, now = Date.now()) {
  return intervals(feed).find(r => Date.parse(r.start) <= now && now < Date.parse(r.end)) ?? null;
}
export function forecastEntry(data, array, horizon, now = Date.now()) {
  const [year, month, day] = londonDateKey(now).split('-').map(Number);
  const target = new Date(Date.UTC(year, month - 1, day + (horizon === 'tomorrow' ? 1 : 0))).toISOString().slice(0, 10);
  const matches = (data?.forecasts ?? []).filter(r => r.array === array && r.target_day === target);
  if (matches.length !== 1) return null;
  const r = matches[0];
  if (r.status !== 'valid' || !finite(r.reading?.value) || r.reading.value < 0) return null;
  return r;
}
export function forecast(data, array, horizon, now = Date.now()) {
  return forecastEntry(data, array, horizon, now)?.reading.value ?? null;
}
export function forecastTotal(data, horizon, now = Date.now()) {
  const entries = ['fit', 'hybrid_1', 'hybrid_2'].map(array => forecastEntry(data, array, horizon, now));
  return entries.every(r => r?.entity_id) && new Set(entries.map(r => r.entity_id)).size === 3
    ? entries.reduce((sum, r) => sum + r.reading.value, 0) : null;
}
export function batteryView(data, now = Date.now()) {
  if (!finite(data?.soc_percent) || data.soc_percent < 0 || data.soc_percent > 100) return null;
  const fetched = Date.parse(data.freshness?.fetched_at);
  if (!Number.isFinite(fetched) || now - fetched > 300000 || fetched - now > 30000) return null;
  const sources = data.freshness?.sources;
  const socAt = Date.parse(sources?.soc_percent?.observed_at);
  if (!Number.isFinite(socAt) || socAt - now > 30000) return null;
  const currentPower = name => {
    const stamp = Date.parse(sources?.[name]?.observed_at);
    const value = data[name];
    return finite(value) && value >= 0 && Number.isFinite(stamp)
      && (now - stamp <= 300000 || (sources?.[name]?.status === 'unchanged' && sources?.[name]?.retrieval_status === 'retrieved')) && stamp - now <= 30000 ? value : null;
  };
  const charge = currentPower('charge_power_w'), discharge = currentPower('discharge_power_w');
  const heldPower = ['charge_power_w', 'discharge_power_w'].some(name => sources?.[name]?.status === 'unchanged');
  const state = (charge > 0 && sources?.charge_power_w?.status === 'unchanged') || (discharge > 0 && sources?.discharge_power_w?.status === 'unchanged') ? 'Last-known flow' : charge > 0 && discharge > 0 ? 'Mixed flow' : charge > 0 ? 'Charging'
    : discharge > 0 ? 'Discharging' : charge === 0 && discharge === 0 ? 'Idle' : 'Power unavailable';
  return { soc: data.soc_percent, charge, discharge, state, socAt,
    heldPower, lastKnown: now - socAt > 300000, future: socAt > now };
}
export const londonTime = value => {
  const date = new Date(value);
  return Number.isFinite(date.valueOf()) ? new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', hour: '2-digit', minute: '2-digit' }).format(date) : '—';
};

// Gaps and assumptions must not become lines through invented measurements.
export function historySegments(rows, intervalSeconds = 60) {
  const accepted = new Set(['valid', 'fresh', 'derived', 'last_known', 'older_report_accepted_via_group', 'future_within_tolerance', 'unchanged', 'derived_unchanged']);
  const segments = []; let segment = []; let previous = null;
  for (const row of rows ?? []) {
    const valid = finite(row.value) && Number.isFinite(row.sampled_at) && accepted.has(row.status);
    if (!valid || previous !== null && row.sampled_at - previous > intervalSeconds * 2) {
      if (segment.length) segments.push(segment); segment = [];
    }
    if (valid) segment.push(row);
    previous = row.sampled_at;
  }
  if (segment.length) segments.push(segment);
  return segments;
}


export function costReading(payload, key, now = Date.now()) {
  const entry = payload?.readings?.[key];
  const fetched = Date.parse(payload?.fetched_at);
  if (!Number.isFinite(fetched) || now - fetched > 180000 || fetched - now > 30000 || !finite(entry?.reading?.value) || !['valid', 'delayed_period', 'unchanged'].includes(entry.status)) return null;
  const today = londonDateKey(now);
  if (key.includes('_today_') && entry.period_day !== today) return null;
  return { ...entry, value: entry.reading.value };
}
export function todayCostTotal(payload, now = Date.now()) {
  const electricity = costReading(payload, 'electricity_today_cost', now);
  const gas = costReading(payload, 'gas_today_cost', now);
  return electricity && gas ? electricity.value + gas.value : null;
}

export function socReport(observed, now) {
  const stamp = new Intl.DateTimeFormat('en-GB', {timeZone: 'Europe/London', dateStyle: 'medium', timeStyle: 'short'}).format(observed);
  const minutes = Math.floor((now - observed) / 60000);
  return `Home Assistant report ${stamp}${observed > now ? ' · HA clock ahead' : ` · ${minutes} min old`}`;
}

export function gridExportView(source, period, now = Date.now()) {
  if (source?.status !== 'valid') return { value: null, note: humanStatus(source?.status) };
  const report = reading(source, now);
  if (report.value === null) return report;
  if (report.value < 0 || source.reading.unit !== 'kWh') return { value: null, note: 'Unavailable' };
  const periodLength = { daily: 10, monthly: 7, yearly: 4 }[period];
  if (periodLength) {
    const reportDate = londonDateKey(source.reading.observed_at).slice(0, periodLength);
    if (reportDate !== londonDateKey(now).slice(0, periodLength)) return { value: null, note: humanStatus('stale') };
  }
  return report;
}

export const plannerUsageBands = [
  { max: 2, colour: 'green', label: 'Very light' },
  { max: 4, colour: 'lime', label: 'Light' },
  { max: 6, colour: 'yellow', label: 'Moderate' },
  { max: 8, colour: 'orange', label: 'Heavy' },
  { max: 10, colour: 'red', label: 'Very heavy' },
];
const plannerUsageUnset = { colour: 'grey', label: 'Not set' };

export function plannerUsage(rating) {
  if (!Number.isInteger(rating) || rating < 0) return plannerUsageUnset;
  return plannerUsageBands.find(band => rating <= band.max) ?? plannerUsageUnset;
}

export function plannerDemandLabel(kwh) {
  return Number.isFinite(kwh) ? `${kwh.toFixed(1)} kWh` : '';
}

export function savingsDisplay(report) {
  if (!report || typeof report !== 'object' || !report.financial || !report.coverage || !report.energy) return null;
  const f = report.financial;
  const money = n => finite(n) ? new Intl.NumberFormat('en-GB', {style:'currency', currency:'GBP'}).format(n) : '—';
  const delta = f.savings_gbp;
  return { actual: money(f.actual_import_gbp), counter: money(f.estimated_no_battery_gbp),
    delta: money(delta), direction: !finite(delta) ? 'unknown' : delta > 0 ? 'saving' : delta < 0 ? 'extra' : 'neutral',
    label: !finite(delta) || delta >= 0 ? 'Estimated avoided cost' : 'Estimated extra cost (negative saving)',
    note: !finite(delta) ? 'No comparable financial coverage' : delta > 0 ? 'Lower import expenditure' : delta < 0 ? 'Higher import expenditure' : 'No expenditure difference',
    percent: finite(f.percentage_reduction) ? `${f.percentage_reduction.toFixed(1)}%` : '—',
    standalone: money(f.standalone_actual_import_gbp) };
}

export function heatingView(payload, now = Date.now(), transportFailed = false) {
  if (payload?.enabled !== true) return null;
  const received = Date.parse(payload.last_successful_retrieval_at);
  const age = Number.isFinite(received) ? Math.max(0,(now-received)/1000) : Infinity;
  const polling = finite(payload.polling_interval_seconds) && payload.polling_interval_seconds > 0 ? payload.polling_interval_seconds : null;
  const staleAfter = finite(payload.stale_after_seconds) && payload.stale_after_seconds > 0 ? payload.stale_after_seconds : 3600;
  const stale = Number.isFinite(received) && age > staleAfter;
  const lastKnown = transportFailed || payload.connection_status !== 'connected' || payload.thermostat_online === false || payload.freshness === 'device_offline';
  const uncertain = stale || lastKnown || !Number.isFinite(received);
  const demand = payload.heating_demand === true ? 'On' : payload.heating_demand === false ? 'Off' : 'Unavailable';
  const temp = v => finite(v) ? `${v.toFixed(1)}°C` : '—';
  const mode = ({automatic:'Automatic programme',hold:'Hold',holiday:'Holiday',off:'Off',frost_protection:'Frost protection'})[payload.operating_mode] ?? 'Mode unavailable';
  const scheduled = payload.next_normal_session;
  const next = Date.parse(scheduled?.at);
  let nextLabel = '—';
  if (Number.isFinite(next) && next > now) {
    const date = londonDateKey(next), today = londonDateKey(now);
    const [y,m,d] = today.split('-').map(Number);
    const tomorrow = new Date(Date.UTC(y,m-1,d+1)).toISOString().slice(0,10);
    const prefix = date===today ? '' : date===tomorrow ? 'Tomorrow ' : new Intl.DateTimeFormat('en-GB',{timeZone:'Europe/London',weekday:'short',day:'numeric',month:'short'}).format(next)+' ';
    nextLabel = prefix+londonTime(next);
  }
  const status = transportFailed ? 'HEMS connection unavailable' : payload.connection_status==='configuration_error' ? 'Salus configuration needed' : payload.connection_status==='connecting' ? 'Connecting to Salus' : payload.connection_status!=='connected' ? 'Salus unavailable' : payload.thermostat_online===false ? 'Salus connected · thermostat offline' : stale ? 'Salus data stale' : payload.thermostat_online===true ? 'Salus connected' : 'Salus connected · device status unknown';
  const receivedLabel = Number.isFinite(received) ? `Last received ${new Intl.DateTimeFormat('en-GB',{timeZone:'Europe/London',dateStyle:'medium',timeStyle:'short'}).format(received)}` : 'No successful retrieval';
  const detail = [receivedLabel,polling===null ? null : `Polling every ${polling}s`,stale ? 'Last-known data · stale' : lastKnown && Number.isFinite(received) ? 'Last-known data · connection or device unavailable' : null,'Thermostat demand, not burner activity'].filter(Boolean).join(' · ');
  return {demand, temperature:temp(payload.current_temperature_c),target:temp(payload.target_temperature_c),next:nextLabel,
    nextTarget:nextLabel==='—' ? '—' : temp(scheduled.target_c),nextHeading:payload.operating_mode==='automatic' && !uncertain ? 'Next session' : 'Next normal session',
    mode,detail,status,active:payload.heating_demand===true && !uncertain,
    connected:!uncertain, freshness:stale?'stale':payload.thermostat_online===false?'device_offline':lastKnown && Number.isFinite(received)?'last_known':Number.isFinite(received)?'fresh':'unavailable'};
}

// Recorded AC-equivalent solar energy today; forecast is a full-day estimate,
// so a negative difference while accumulating is not a failure.
export function solarActualView(payload, forecasts, now = Date.now()) {
  const valid = payload?.date === londonDateKey(now);
  const comparison = (entry, forecastKwh) => {
    const actual = valid && finite(entry?.actual_kwh) && entry.actual_kwh >= 0 && entry.covered_seconds > 0 ? entry.actual_kwh : null;
    const difference = finite(actual) && finite(forecastKwh) ? actual - forecastKwh : null;
    return { actual, difference, coverage: finite(actual) && finite(entry?.coverage_percent) ? entry.coverage_percent : null,
      partial: finite(actual) && entry?.status === 'partial', percent: finite(actual) && finite(forecastKwh) && forecastKwh > 0 ? actual/forecastKwh*100 : null };
  };
  return { arrays: Object.fromEntries(['fit','hybrid_1','hybrid_2'].map(id => [id,comparison(payload?.arrays?.[id],forecast(forecasts,id,'today',now))])),
    combined: comparison(payload?.combined,forecastTotal(forecasts,'today',now)), mappingConfirmed: valid && payload.mapping_confirmed === true,
    factors: valid ? (payload.hybrid_dc_to_ac_factors ?? []).filter(finite) : [], available: valid };
}


export const make = (tag, text, className) => { const node = document.createElement(tag); if (text !== undefined) node.textContent = text; if (className) node.className = className; return node; };

const reportFormat = new Intl.DateTimeFormat('en-GB', {
  timeZone: 'Europe/London', dateStyle: 'short', timeStyle: 'short',
});

function formatReport(stamp) {
  const at = Date.parse(stamp);
  return Number.isFinite(at) ? reportFormat.format(at) : 'Unavailable';
}

function disclosure(label) {
  const details = make('details');
  details.append(make('summary', label));
  return details;
}

function scrollTable(table) {
  const region = make('div', undefined, 'table-scroll');
  region.tabIndex = 0;
  region.setAttribute('role', 'region');
  region.setAttribute('aria-label', table.firstChild.textContent);
  region.append(table);
  return region;
}

function modellingTable(caption, headings, rows) {
  const table = make('table');
  table.append(make('caption', caption));
  const head = make('thead');
  const heading = make('tr');
  for (const label of headings) {
    const cell = make('th', label);
    cell.scope = 'col';
    heading.append(cell);
  }
  head.append(heading);
  table.append(head);
  const body = make('tbody');
  for (const [label, ...values] of rows) {
    const row = make('tr');
    const cell = make('th', label);
    cell.scope = 'row';
    row.append(cell, ...values.map(value => make('td', value)));
    body.append(row);
  }
  table.append(body);
  return scrollTable(table);
}

const localSlotLabel = stamp => stamp.replace('T', ' ').replace(/([+-]\d{2}:\d{2})$/, ' $1');

function slotDuration(row) {
  const seconds = (Date.parse(row.end) - Date.parse(row.start)) / 1000;
  const wholeMinutes = Math.floor(seconds / 60);
  const remainder = seconds % 60;
  return remainder ? `${wholeMinutes}m ${remainder}s` : `${wholeMinutes}m`;
}

function renderProjection(host, p) {
  const quantity = (value, unit, digits = 2) => Number.isFinite(value) ? `${value.toFixed(digits)} ${unit}` : '—';
  host.append(make('h3', '24-hour solar-aware battery and grid projection'));
  host.append(make('p', 'Read-only self-consumption scenario. Solar follows recently measured half-hour patterns and can differ from tomorrow’s weather.'));
  const source = p.initial_soc_source;
  const observed = Date.parse(source?.observed_at);
  if (Number.isFinite(p.initial_soc_percent)) host.append(make('p', `Starting SOC ${quantity(p.initial_soc_percent, '%', 0)} · Solis inverter · ${source?.status === 'last_known' ? 'last known · ' : ''}${Number.isFinite(observed) ? socReport(observed, Date.parse(p.as_of)) : 'Report time unavailable'}.`));
  if (p.totals) {
   const { grid_import_kwh, grid_export_kwh, end_soc_percent } = p.totals;
   host.append(make('p', `Grid import ${quantity(grid_import_kwh, 'kWh')} · grid export ${quantity(grid_export_kwh, 'kWh')} · ending battery ${quantity(end_soc_percent, '%', 0)}.`));
  } else {
   const missing = p.initial_soc_percent === null
    ? 'A recent collector result with a valid numeric Solis SOC is needed.'
    : 'A gap in demand coverage stops the battery and grid projection.';
   host.append(make('p', `${p.available_intervals} of ${p.intervals.length} intervals have battery and grid estimates. ${missing} 24-hour totals are unavailable.`));
  }
  if (p.intervals_with_baseload_fallback) host.append(make('p', `The configured essential baseload fills ${p.intervals_with_baseload_fallback} demand gaps. These intervals may understate household demand.`));
  if (p.intervals_with_nighttime_zero) host.append(make('p', `${p.intervals_with_nighttime_zero} intervals have zero solar because they fall entirely below civil twilight at the site.`));
  if (p.nighttime_location_configured === false) host.append(make('p', 'Site coordinates are needed to identify nighttime solar zeros.'));
  if (p.intervals_without_full_solar_profile) host.append(make('p', `In ${p.intervals_without_full_solar_profile} of ${p.intervals.length} intervals, at least one solar profile is missing. The scenario gives missing inputs no solar credit.`));
  const details = disclosure('Solar-aware half-hour estimates');
  const input = (value, days) => Number.isFinite(value)
   ? `${quantity(value, 'kWh')} (${days} days)`
   : 'Unavailable';
  details.append(modellingTable(
   '24-hour solar-aware scenario · Europe/London · energy per interval',
   ['Start', 'Duration', 'Demand AC', 'FIT AC', 'Hybrid solar DC', 'Battery at end', 'Grid import AC', 'Grid export AC'],
   p.intervals.map(r => [
    localSlotLabel(r.local_start),
    slotDuration(r),
    r.demand_baseload_fallback ? `${quantity(r.demand_ac_kwh, 'kWh')} · baseload` : `${input(r.demand_ac_kwh, r.demand_days)}${r.demand_occupancy_pooled ? ' · occupancy pooled' : ''}`,
    r.solar_nighttime_zero ? '0 kWh · night assumption' : input(r.fit_ac_kwh, r.fit_days),
    r.solar_nighttime_zero ? '0 kWh · night assumption' : input(r.hybrid_dc_kwh, r.hybrid_days),
    quantity(r.soc_end_percent, '%', 0), quantity(r.flow?.grid_import_kwh, 'kWh'), quantity(r.flow?.grid_export_kwh, 'kWh'),
   ]),
  ));
  host.append(details);
  const methods = disclosure('Projection assumptions and replay accuracy');
  const a = p.assumptions; const c = a.conversion_and_limits;
  methods.append(make('p', `Assumed ${quantity(a.usable_kwh, 'kWh', 3)} usable capacity and ${quantity(a.reserve_percent, '%', 0)} reserve. Charge limit ${quantity(c.max_charge_stored_kw, 'kW')} into storage. Discharge limit ${quantity(c.max_discharge_ac_kw, 'kW')} at the AC output.`));
  const efficiency = value => quantity(value * 100, '%', 0);
  methods.append(make('p', `Assumed conversion efficiencies · hybrid DC to AC ${efficiency(c.hybrid_dc_to_ac)} · hybrid DC to storage ${efficiency(c.pv_dc_to_stored)} · FIT AC to storage ${efficiency(c.fit_ac_to_stored)} · storage to AC ${efficiency(c.stored_to_ac)}.`));
  for (const key of ['dispatch', 'solar', 'demand', 'quality', 'backtest']) methods.append(make('p', a[key]));
  methods.append(make('p', `Demand history used ${p.quality.demand_ac_balance_samples.toLocaleString()} AC balance samples and ${p.quality.demand_direct_positive_samples.toLocaleString()} positive direct readings.`));
  for (const r of p.backtest) {
   const score = (s, unit) => `${quantity(s.mean_absolute_error, unit)} (${s.paired_intervals}/${r.intervals} paired)`;
   methods.append(make('p', `${formatReport(r.as_of)} · mean absolute errors for demand ${score(r.demand_ac_kwh, 'kWh')}, grid import ${score(r.grid_import_kwh, 'kWh')}, grid export ${score(r.grid_export_kwh, 'kWh')} and battery SOC ${score(r.soc_percentage_points, 'percentage points')}.`));
  }
  host.append(methods);
}


const quantity = (value, unit) => Number.isFinite(value)
  ? `${value.toFixed(unit === 'W' || unit === '%' ? 0 : 1)} ${unit}`
  : 'Unavailable';

const readable = value => value.replaceAll('_', ' ');

export function renderModelling(host, model) {
  if (model.projection) renderProjection(host, model.projection);

  const demand = disclosure('Demand outlook and demand-only SOC');
  demand.append(make('p', model.diagnostics.soc_scenario));
  demand.append(modellingTable(
    'Demand-only scenario · Europe/London',
    ['Start', 'Demand', 'Descriptive range', 'Demand-only SOC at end'],
    model.predictions.map(p => [
      localSlotLabel(p.local_start),
      quantity(p.demand_w, 'W'),
      Number.isFinite(p.low_w) ? `${quantity(p.low_w, 'W')} – ${quantity(p.high_w, 'W')}` : 'Unavailable',
      quantity(p.soc_scenario_end_percent, '%'),
    ]),
  ));
  host.append(demand);

  const comparisons = model.solar_comparisons;
  const paired = comparisons.filter(s => Number.isFinite(s.error_actual_minus_forecast_kwh)).length;
  const actuals = comparisons.filter(s => Number.isFinite(s.actual_estimate_kwh)).length;
  const solar = disclosure(`Solar forecast accuracy · ${paired} of ${comparisons.length} paired`);
  solar.append(make('p', `${actuals} array-days have enough telemetry for an actual estimate.`));
  if (comparisons.some(s => s.coverage_basis === 'full_day')) {
    solar.append(make('p', 'Without site coordinates, comparisons require coverage of the full local day.'));
  }
  solar.append(modellingTable(
    'Daily solar comparisons · Europe/London',
    ['Day and array', 'Forecast', 'Actual estimate', 'Actual − forecast', 'Coverage', 'Forecast first seen', 'Provider issued'],
    comparisons.map(s => [
      `${s.day} · ${s.array === 'fit' ? 'FIT' : readable(s.array).replace('hybrid', 'Hybrid')} · ${s.basis}`,
      quantity(s.forecast?.kwh, 'kWh'),
      quantity(s.actual_estimate_kwh, 'kWh'),
      quantity(s.error_actual_minus_forecast_kwh, 'kWh'),
      s.coverage_basis === 'no_daylight' ? 'No daylight or civil twilight'
        : `${s.coverage_percent}% · ${s.coverage_basis === 'daylight_and_twilight' ? 'daylight and twilight' : 'full day'}`,
      formatReport(s.forecast?.first_seen),
      formatReport(s.forecast?.provider_issued_at),
    ]),
  ));
  if (comparisons.length) solar.append(make('p', comparisons[0].note));
  host.append(solar);

  const d = model.diagnostics;
  const b = model.battery;
  const ready = model.profiles.filter(p => p.ready).length;
  const training = disclosure('Demand training and battery telemetry');
  host.append(make('p', `${d.accepted_samples.toLocaleString('en-GB')} accepted samples · ${ready} hourly demand profiles ready`, 'small muted'));
  training.append(make('p', `Up to ${d.training_days} days of history. Each hourly profile needs ${d.minimum_days_per_hour} dates with ${d.minimum_samples_per_hour} readings each. Essential baseload ${quantity(d.essential_baseload_w, 'W')}.`));
  for (const key of ['occupancy_basis', 'uncertainty', 'missing_data', 'assumptions']) {
    training.append(make('p', d[key]));
  }
  training.append(make('p', `Estimated energy above reserve ${quantity(b.above_reserve_kwh, 'kWh')}. Median active charge ${quantity(b.charge.median_active_w, 'W')} and discharge ${quantity(b.discharge.median_active_w, 'W')}.`));
  training.append(make('p', b.efficiency_reason));
  const counts = make('ul');
  for (const [metric, count] of Object.entries(d.accepted_by_metric)) {
    counts.append(make('li', `${readable(metric)} · ${count.toLocaleString('en-GB')}`));
  }
  training.append(counts);
  training.append(modellingTable(
    'Hourly demand profiles · Europe/London',
    ['Hour', 'Occupancy', 'Median', 'Qualifying days', 'Status'],
    model.profiles.map(p => [
      `${String(p.hour).padStart(2, '0')}:00`, readable(p.occupancy), quantity(p.median_w, 'W'),
      p.days, p.ready ? 'Ready' : 'Insufficient history',
    ]),
  ));
  host.append(training);
}

const $ = id => document.getElementById(id);
const put = (id, value) => { const node = $(id); if (node && node.textContent !== String(value)) node.textContent = value; };
const SVG = 'http://www.w3.org/2000/svg';
const svgNode = (tag, attrs = {}) => { const el = document.createElementNS(SVG, tag); for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, value); return el; };
const state = { records: {}, day: 'today', auto: true, busy: false, lastLive: null };
const resources = { heating: 15000, 'demand-today': 60000, 'solar-today': 60000, costs: 60000, 'grid-export': 60000, energy: 15000, battery: 15000, prices: 300000, forecasts: 300000, health: 60000, version: Infinity };
const data = key => state.records[key]?.error ? null : state.records[key]?.data;
function pref(key, fallback) { try { return localStorage.getItem(`hems-${key}`) ?? fallback; } catch { return fallback; } }
function save(key, value) { try { localStorage.setItem(`hems-${key}`, value); } catch { /* Display remains usable without storage. */ } }
function batteryRender(now) {
  const b = batteryView(data('battery'), now);
  put('battery-soc', b ? `${Math.round(b.soc)}%` : '—'); put('battery-state', b?.state ?? 'Unavailable');
  put('charge', power(b?.charge)); put('discharge', power(b?.discharge));
  put('battery-quality', b ? `Solis inverter SOC · ${socReport(b.socAt, now)}${b.heldPower ? " · Includes unchanged power states" : ""}` : 'Battery SOC unavailable.');
  put('battery-freshness', b ? b.lastKnown ? 'Last-known SOC' : b.future ? 'HA clock ahead' : 'Recent HA report' : 'Unavailable');
  const fill = $('battery-fill'); const height = b ? b.soc * .9 : 0;
  fill.setAttribute('height', height); fill.setAttribute('y', 101 - height);
  const active = b && (b.charge !== null || b.discharge !== null) ? Math.max(b.charge, b.discharge) : null;
  put('flow-battery', b ? `${b.state} · ${power(active)}` : 'Unavailable');
}
function energyRender(now) {
  const e = data('energy');
  const sourceMap = { fit: 'fit_pv', pv1: 'hybrid_pv_1', pv2: 'hybrid_pv_2', home: 'household', import: 'grid_import', export: 'grid_export', 'net-grid': 'grid_net', 'calculated-load': 'household_ac_balance' };
  for (const [id, source] of Object.entries(sourceMap)) put(id, power(reading(e?.[source], now).value));
  const received = state.records.energy?.lastSuccess;
  const total = received && now - received <= 300000 ? solarEstimate(e, now) : null;
  const current = finite(total);
  put('solar', power(total)); put('flow-solar', power(total));
  const assumed = Number(e?.solar_assumed_zero_inputs ?? 0);
  const olderSolar = Number(e?.solar_older_report_inputs ?? 0);
  const fitNote = (Number(e?.solar_unchanged_inputs ?? e?.solar_unchanged_zero_inputs ?? 0) ? " Includes unchanged state estimates." : "") + (olderSolar ? " Recent FIT inverter activity corroborates an older AC report." : "");
  put('solar-quality', (!e || !current ? 'Solar data unavailable.' : assumed ? `${assumed} solar ${assumed === 1 ? 'input' : 'inputs'} unavailable · nighttime FIT assumption.` : ['valid_estimate', 'estimated_with_older_reports'].includes(e.solar_total_status) ? 'Estimate · FIT AC plus hybrid DC inputs.' : 'Total is not verified.') + (current ? fitNote : ''));
  const home = reading(e?.household, now); const net = reading(e?.grid_net, now);
  put('reported-load', e?.household?.entity_id ? power(home.value) : 'Not configured');
  put('home-quality', home.note); put('flow-home', power(home.value));
  put('net-grid', power(net.value)); put('flow-grid', finite(net.value) ? `${power(Math.abs(net.value))} ${net.value < 0 ? 'exporting' : net.value > 0 ? 'importing' : 'balanced'}` : 'Unavailable');
  put('grid-direction', finite(net.value) ? net.value < 0 ? 'Exporting to grid' : net.value > 0 ? 'Importing from grid' : 'Grid balanced' : 'Grid unavailable');
  put('grid-arrow', finite(net.value) ? net.value < 0 ? '→' : net.value > 0 ? '←' : '↔' : '—');
  put('grid-quality', e?.grid_import?.status === 'derived' || e?.grid_export?.status === 'derived' ? 'Directional flow derived from signed net power.' : net.note);
  put('confidence', !e ? 'Live energy readings unavailable.' : `${assumed ? `${assumed} assumed-zero solar inputs. ` : ''}${batteryView(data('battery'), now)?.lastKnown ? 'Battery SOC is last-known. ' : ''}Source quality is shown below.`);
}
function drawRates(rates, now) {
  const host = $('price-chart'); host.replaceChildren();
  if (!rates.length) { host.append(make('p', 'No published intervals are available for this schedule.', 'chart-empty')); return; }
  const width = 640, height = 228, left = 48, top = 18, plotW = 574, plotH = 158;
  const values = rates.map(r => r.value_inc_vat * 100);
  const min = Math.min(0, ...values), max = Math.max(1, ...values) * 1.12;
  const y = n => top + (max - n) / (max - min) * plotH;
  const chart = svgNode('svg', { viewBox: `0 0 ${width} ${height}`, role: 'img', 'aria-label': `${state.day === 'today' ? 'Today' : 'Tomorrow'}: ${rates.length} published half-hour prices. Exact times and prices are available in the table below.` });
  for (let i = 0; i < 4; i++) { const v = min + (max - min) * i / 3; const lineY = y(v); chart.append(svgNode('line', { x1: left, x2: width - 12, y1: lineY, y2: lineY, class: 'chart-grid' })); const label = svgNode('text', { x: left - 8, y: lineY + 5, 'text-anchor': 'end' }); label.textContent = `${Math.round(v)}p`; chart.append(label); }
  const start = Date.parse(rates[0].start), end = Date.parse(rates.at(-1).end);
  for (const rate of rates) {
    const value = rate.value_inc_vat * 100;
    const x = left + (Date.parse(rate.start) - start) / (end - start) * plotW;
    const barWidth = Math.max(1, 1800000 / (end - start) * plotW - 2);
    const isCurrent = Date.parse(rate.start) <= now && now < Date.parse(rate.end);
    const rect = svgNode('rect', { x, y: Math.min(y(0), y(value)), width: barWidth, height: Math.max(1, Math.abs(y(value) - y(0))), rx: 1, class: isCurrent ? 'bar-current' : value < 0 ? 'bar-negative' : 'bar' });
    const title = svgNode('title'); title.textContent = `${londonTime(rate.start)}–${londonTime(rate.end)}: ${value.toFixed(2)} p/kWh`; rect.append(title); chart.append(rect);
  }
  chart.append(svgNode('line', { x1: left, x2: width - 12, y1: y(0), y2: y(0), class: 'chart-grid' }));
  const marks = [...new Set([0, Math.floor(rates.length / 4), Math.floor(rates.length / 2), Math.floor(rates.length * 3 / 4), rates.length - 1])];
  for (const index of marks) { const x = left + (Date.parse(rates[index].start) - start) / (end - start) * plotW; const label = svgNode('text', { x, y: 207, 'text-anchor': index === rates.length - 1 ? 'end' : 'start' }); label.textContent = londonTime(rates[index].start); chart.append(label); }
  host.append(chart);
}
let ratesSignature = '';
function pricesRender(now) {
  const prices = data('prices'); const feed = state.day === 'today' ? prices : prices?.next_day;
  const current = currentRate(prices, now);
  put('grid-price', current ? `${(current.value_inc_vat * 100).toFixed(2)} p/kWh` : 'Unavailable');
  put('grid-period', current ? `${londonTime(current.start)}–${londonTime(current.end)}` : 'No current interval');
  const rates = dayRates(feed, state.day === 'today' ? 0 : 1, now);
  put('price-value', state.day === 'today' && current ? `${(current.value_inc_vat * 100).toFixed(2)} p/kWh` : state.day === 'tomorrow' && rates.length ? `${Math.min(...rates.map(r => r.value_inc_vat * 100)).toFixed(2)} p/kWh` : 'Unavailable');
  put('price-label', state.day === 'today' ? 'Current rate, including VAT' : 'Lowest published rate, including VAT');
  put('price-period', state.day === 'today' && current ? `${londonTime(current.start)}–${londonTime(current.end)}` : state.day === 'tomorrow' ? 'Tomorrow’s published schedule' : 'Outside published coverage');
  const formatDate = value => new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' }).format(new Date(value));
  put('price-coverage', rates.length ? `${rates.length} half-hours · ${formatDate(rates[0].start)} to ${formatDate(rates.at(-1).end)}. Gaps aren’t filled.` : intervals(feed).length ? 'No published intervals for the selected date.' : humanStatus(feed?.status));
  const signature = JSON.stringify([state.day, rates, current?.start]);
  if (signature !== ratesSignature) {
    ratesSignature = signature; drawRates(rates, now); const tbody = $('rates-body'); tbody.replaceChildren();
    for (const r of rates) { const row = make('tr'); if (Date.parse(r.start) <= now && now < Date.parse(r.end)) row.className = 'current'; for (const value of [londonTime(r.start), londonTime(r.end), (r.value_inc_vat * 100).toFixed(2)]) row.append(make('td', value)); tbody.append(row); }
    put('rates-caption', `${state.day === 'today' ? 'Today' : 'Tomorrow'} · published rates · Europe/London`);
  }
}
let lastForecastCardKey = null;
function forecastsRender(now) {
  const f = state.records.forecasts?.data, actual = solarActualView(data('solar-today'), f, now);
  const host = $('forecast-arrays');
  const kwh = value => finite(value) ? `${value.toFixed(2)} kWh` : '—';
  const difference = value => finite(value) ? `${value < 0 ? '−' : value > 0 ? '+' : ''}${Math.abs(value).toFixed(2)} kWh` : '—';
  const coverage = value => !finite(value.actual) ? 'No recorded generation' : finite(value.coverage) ? `${value.coverage.toFixed(1)}% elapsed coverage${value.partial ? ' · recorded so far' : ''}` : 'Coverage unavailable';
  const cached = (id,horizon) => { const r = forecastEntry(f,id,horizon,now); return !!r && (r.cached || r.horizon !== horizon || state.records.forecasts?.error); };
  const arrays = [['fit', 'Original FIT (SW)'], ['hybrid_1', 'Hybrid (NW)'], ['hybrid_2', 'Hybrid (W)']].map(([id,label])=>({id,label,today:forecast(f,id,'today',now),tomorrow:forecast(f,id,'tomorrow',now),actual:actual.arrays[id]}));
  const key = JSON.stringify(arrays.map(a=>[a.id,a.today,a.tomorrow,cached(a.id,'today'),cached(a.id,'tomorrow'),kwh(a.actual.actual),difference(a.actual.difference),coverage(a.actual),actual.mappingConfirmed,actual.available]));
  if (key!==lastForecastCardKey) {
    lastForecastCardKey=key;
    const cards=arrays.map(({id,label,today,tomorrow,actual:value})=>{
      const card = make('div', undefined, 'forecast-array'); card.append(make('h3', label));
      for (const [horizon, color, amount] of [['today', 'blue', today], ['tomorrow', 'green', tomorrow]]) {
        const row = make('div', undefined, `forecast-row ${color}`);
        const bar = svgNode('svg', { viewBox: '0 0 50 14', 'aria-hidden': 'true' }); bar.append(svgNode('rect', { width: 50, height: 14, rx: 3, fill: '#29364a' }));
        if (finite(amount)) bar.append(svgNode('rect', { width: Math.min(50, amount / 10 * 50), height: 14, rx: 3, fill: horizon === 'today' ? '#76aaff' : '#47e28b' }));
        row.append(bar, make('span', finite(amount) ? kwh(amount) + (cached(id,horizon) ? ' · Cached' : '') : 'Unavailable')); row.setAttribute('aria-label', `${horizon}: ${finite(amount) ? amount.toFixed(2) + ' kilowatt-hours' + (cached(id,horizon) ? ', cached' : '') : 'unavailable'}`); card.append(row);
      }
      const actualBlock=make('div',undefined,'forecast-actual');
      actualBlock.append(make('span','Actual today','muted'),make('strong',kwh(value.actual)),make('span',`Difference: ${difference(value.difference)}`,'muted'),make('small',id!=='fit' && actual.available && !actual.mappingConfirmed ? 'Orientation not confirmed' : coverage(value),'muted'));
      card.append(actualBlock);return card;
    });
    host.replaceChildren(...cards);
  }
  for (const horizon of ['today', 'tomorrow']) { const total = forecastTotal(f, horizon, now); put(`forecast-${horizon}`, finite(total) ? kwh(total) : 'Unavailable'); }
  put('solar-actual-total',kwh(actual.combined.actual));put('solar-actual-difference',difference(actual.combined.difference));
  put('solar-actual-percent',finite(actual.combined.percent)?`${actual.combined.percent.toFixed(1)}%`:'—');
  put('solar-actual-quality',coverage(actual.combined));
  put('solar-actual-basis',`Actuals: FIT reported AC + estimated hybrid AC${actual.factors.length ? ' (DC × '+actual.factors.join(' / ')+')' : ''}; combined uses shared coverage. FIT 20 W keep-alive power direction remains unresolved. Differences are against a full-day forecast.`);
  const stamps = arrays.flatMap(a => ['today','tomorrow'].map(h => Date.parse(forecastEntry(f,a.id,h,now)?.source_timestamps?.observed_at))).filter(Number.isFinite);
  const oldest = stamps.length ? new Intl.DateTimeFormat('en-GB',{timeZone:'Europe/London',day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'}).format(Math.min(...stamps)) : null;
  put('forecast-quality', 'Latest available forecasts from Forecast.Solar via Home Assistant.' + (oldest ? ` Oldest source report: ${oldest}.` : ' No applicable source reports.') + (arrays.some(a => ['today','tomorrow'].some(h => cached(a.id,h))) ? ' Includes cached forecasts.' : ''));
}
const exportPeriods = [['daily', 'Export today'], ['monthly', 'Export this month'], ['yearly', 'Export this year']];
const exportText = report => report.value === null ? report.note : `${report.value.toFixed(2)} kWh`;

function gridExportRender(now) {
  const totals = data('grid-export');
  for (const [period] of exportPeriods) {
    put(`grid-export-${period}`, exportText(gridExportView(totals?.[period], period, now)));
  }
}

function diagnosticsRender(now) {
  const host = $('diagnostics-body'); host.replaceChildren(); const e = data('energy');
  const rows = [['FIT solar', e?.fit_pv], ['Hybrid PV 1', e?.hybrid_pv_1], ['Hybrid PV 2', e?.hybrid_pv_2], ['Household load', e?.household], ['Grid net', e?.grid_net], ['Hybrid AC', e?.hybrid_ac]];
  for (const [key, label] of [['soc_percent', 'Battery state of charge'], ['charge_power_w', 'Battery charge'], ['discharge_power_w', 'Battery discharge']]) { const source = data('battery')?.freshness?.sources?.[key]; rows.push([label, source ? { status: source.status, reading: source } : null]); }
  const fitActivity = e?.fit_pv?.freshness?.activity_source;
  if (fitActivity) rows.push(['FIT inverter activity (older AC report)', { status: fitActivity.status, reading: fitActivity }]);
  const activity = data('battery')?.freshness?.activity_source;
  if (activity) rows.push(['Hybrid inverter activity (battery group)', { status: activity.status, reading: activity }]);
  const totals = data('grid-export');
  for (const [period, label] of [...exportPeriods, ['cumulative', 'Cumulative export']]) {
    const source = period === 'cumulative' ? totals?.diagnostics?.cumulative : totals?.[period];
    const report = gridExportView(source, period, now);
    const rowLabel = `Octopus · ${label}`;
    rows.push([rowLabel, source, period === 'cumulative' ? exportText(report) : report.note]);
  }
  for (const [label, source, displayQuality] of rows) {
    const status = source?.status;
    const quality = ({ valid: 'Reported', derived: 'Calculated', fresh: 'Recent report', older_report_accepted_via_group: 'Older report · accepted via group', assumed_zero: `Assumed zero · ${humanStatus(source?.source_status).toLowerCase()}`, estimated_with_assumed_zero: 'Estimate · assumed solar zero', future_within_tolerance: 'Clock ahead · within tolerance' })[status] ?? humanStatus(status);
    const row = make('tr'); row.append(make('th', label), make('td', displayQuality ?? quality), make('td', londonTime(source?.reading?.observed_at ?? source?.reading?.observed_from))); row.firstChild.scope = 'row'; host.append(row);
  }
}
const plannerDayTypes = {
  wfh: { label: 'WFH', icon: 'home' },
  in_office: { label: 'In Office', icon: 'briefcase' },
  non_working_day: { label: 'Non-working day', short: 'Day Off', icon: 'coffee' },
  away_for_the_day: { label: 'Away for the day', short: 'Away', icon: 'away' },
  on_holiday: { label: 'On holiday', short: 'Holiday', icon: 'holiday' },
};

const demandTodayDay = new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/London' });
const demandTodayLabel = new Intl.DateTimeFormat('en-GB', { timeZone: 'UTC', weekday: 'long', day: 'numeric', month: 'short' });

function renderDemandToday(now) {
  const payload = data('demand-today');
  const today = payload?.date === demandTodayDay.format(now) ? payload : null;
  const type = plannerDayTypes[today?.day_type];
  put('demand-today-plan', today
    ? `${demandTodayLabel.format(new Date(today.date))} · ${type?.short ?? type?.label ?? 'Day type unset'}`
    : 'Today’s plan unavailable');
  put('demand-today-rating', Number.isInteger(today?.usage_rating) ? `${today.usage_rating}/10` : '—');
  put('demand-today-predicted', plannerDemandLabel(today?.predicted_kwh) || '—');
  put('demand-today-consumed', plannerDemandLabel(today?.consumed_kwh) || '—');
  const percent = today?.percent_consumed;
  const bar = $('demand-today-bar');
  const value = finite(percent) ? Math.max(0, Math.min(100, percent)) : 0;
  if (bar.hidden !== !finite(percent)) bar.hidden = !finite(percent);
  if (bar.value !== value) bar.value = value;
  const percentageText = finite(percent) ? `${percent.toFixed(1)}%` : '—';
  if (bar.getAttribute('aria-valuetext') !== percentageText) bar.setAttribute('aria-valuetext', percentageText);
  put('demand-today-percent', percentageText);

  const measurement = Date.parse(today?.latest_valid_measurement_at);
  const sample = Date.parse(today?.latest_valid_sample_at);
  const stale = today?.status === 'stale' || (!['unchanged_zero_estimate','unchanged_state_estimate'].includes(today?.latest_measurement_confidence) && Number.isFinite(measurement) && now - measurement > 300000)
    || (Number.isFinite(sample) && now - sample > 300000);
  const incomplete = today?.status === 'incomplete' || today?.partial_first_day || stale;
  let difference = 'Comparison unavailable';
  if (!finite(today?.predicted_kwh)) difference = 'No frozen demand prediction for today.';
  else if (!finite(today?.consumed_kwh)) difference = 'Waiting for measured consumption…';
  else if (today.above_prediction_kwh > 0) difference = `${plannerDemandLabel(today.above_prediction_kwh)} above the prediction`;
  else if (finite(today.remaining_kwh)) difference = `${plannerDemandLabel(today.remaining_kwh)} of predicted demand remaining`;
  if (incomplete && finite(today?.consumed_kwh) && finite(today?.predicted_kwh)) difference += ' · recorded intervals only';
  put('demand-today-remaining', difference);

  const coverage = finite(today?.coverage_percent) ? ` · ${today.coverage_percent.toFixed(1)}% coverage to report time` : '';
  const status = !finite(today?.consumed_kwh) ? 'Consumption unavailable'
    : stale ? 'Latest reading stale or invalid'
    : incomplete ? 'Incomplete coverage' : 'Covered through latest sample';
  put('demand-today-status', status + coverage + (['unchanged_zero_estimate','unchanged_state_estimate'].includes(today?.latest_measurement_confidence) ? ' · Unchanged state estimate' : '') + (today?.partial_first_day ? ' · Recording started partway through today' : ''));
  put('demand-today-measurement', Number.isFinite(measurement)
    ? `Latest valid measurement ${londonTime(today.latest_valid_measurement_at)}` : 'Latest valid measurement —');
}

function heatingRender(now) {
  const record=state.records.heating;
  const view=heatingView(record?.data,now,Boolean(record?.error));
  const section=$('central-heating');
  if(section.hidden===Boolean(view)) section.hidden=!view;
  if(!view) return;
  const demand=view.active?'active':'neutral';
  if(section.dataset.demand!==demand) section.dataset.demand=demand;
  if(section.dataset.freshness!==view.freshness) section.dataset.freshness=view.freshness;
  for(const [id,value] of Object.entries({'demand':view.demand,'temp':view.temperature,'target':view.target,'next':view.next,'next-target':view.nextTarget,'next-label':view.nextHeading,'connection':view.status,'mode':view.mode,'detail':view.detail})) put('heating-'+id,value);
  const dot=$('heating-dot'),cls='dot '+(view.connected?'online':'offline');
  if(dot.className!==cls) dot.className=cls;
}
function render() {
  const now = Date.now(); batteryRender(now); energyRender(now); gridExportRender(now); pricesRender(now); forecastsRender(now); diagnosticsRender(now); costsRender(now); renderDemandToday(now); heatingRender(now);
  const health = data('health'); const healthAge = now - (state.records.health?.lastSuccess ?? 0);
  const online = health?.status === 'healthy' && healthAge <= 120000;
  put('health', online ? 'HEMS Online' : 'Connection unavailable'); put('sidebar-status', online ? 'Service online' : 'Service unavailable');
  for (const id of ['health-dot', 'service-dot']) $(id).className = `dot ${online ? 'online' : 'offline'}`;
  put('last-refresh', state.lastLive ? `Last received ${londonTime(state.lastLive)}` : 'Waiting for live data');
  const failed = Object.entries(state.records).filter(([, r]) => r.error).map(([key]) => key);
  const notice = $('notice'); notice.hidden = !failed.length && state.auto;
  notice.textContent = failed.length ? `Unable to refresh ${failed.join(', ')}. Affected readings are unavailable; retry with Refresh.` : 'Automatic refresh is paused. Values will age out; press Refresh for a new reading.';
  put('clock', new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', dateStyle: 'medium', timeStyle: 'short' }).format(now));
  const version = data('version')?.version; put('version', version ? `v${version}` : 'Version unavailable'); put('footer-version', version ? `v${version}` : '');
}
async function fetchResource(key) {
  const controller = new AbortController(); const timeout = setTimeout(() => controller.abort(), 25000);
  try {
    const response = await fetch(`/api/${key}`, { method: 'GET', cache: 'no-store', signal: controller.signal, headers: { Accept: 'application/json' } });
    if (!response.ok) throw new Error('Request unsuccessful');
    const payload = await response.json(); if (!payload || typeof payload !== 'object' || Array.isArray(payload)) throw new Error('Invalid response');
    const delay = key==='heating' ? (payload.enabled===false ? 300000 : finite(payload.polling_interval_seconds) ? Math.max(15000,Math.min(300000,payload.polling_interval_seconds*1000)) : resources[key]) : resources[key];
    state.records[key] = { data: payload, lastSuccess: Date.now(), nextDue: Date.now() + delay, error: false };
    if (key === 'energy') state.lastLive = Date.now();
  } catch {
    const old = state.records[key]; state.records[key] = { data: ['heating','forecasts'].includes(key) ? old?.data ?? null : null, lastSuccess: old?.lastSuccess, nextDue: Date.now() + Math.min(resources[key], 30000), error: true };
  } finally { clearTimeout(timeout); }
}
async function refresh(force = false) {
  if (state.busy || document.hidden || (!state.auto && !force)) return;
  const keys = Object.keys(resources).filter(key => force || !state.records[key] || state.records[key].nextDue <= Date.now());
  if (!keys.length) return;
  state.busy = true; $('refresh').disabled = true; $('refresh').setAttribute('aria-busy', 'true');
  try { await Promise.allSettled(keys.map(fetchResource)); render(); }
  finally { state.busy = false; $('refresh').disabled = false; $('refresh').setAttribute('aria-busy', 'false'); }
}
state.auto = pref('auto', 'true') !== 'false'; $('auto-refresh').checked = state.auto;
$('large-text').checked = pref('large', 'false') === 'true'; document.documentElement.classList.toggle('large-text', $('large-text').checked);
$('refresh').addEventListener('click', () => refresh(true));
$('auto-refresh').addEventListener('change', event => { state.auto = event.target.checked; save('auto', String(state.auto)); render(); if (state.auto) refresh(true); });
$('large-text').addEventListener('change', event => { document.documentElement.classList.toggle('large-text', event.target.checked); save('large', String(event.target.checked)); });
for (const button of document.querySelectorAll('[data-day]')) button.addEventListener('click', () => { state.day = button.dataset.day; for (const peer of document.querySelectorAll('[data-day]')) peer.setAttribute('aria-pressed', String(peer === button)); pricesRender(Date.now()); });
for (const link of document.querySelectorAll('nav a')) link.addEventListener('click', () => { for (const peer of document.querySelectorAll('nav a')) { peer.classList.toggle('active', peer === link); if (peer === link) peer.setAttribute('aria-current', 'location'); else peer.removeAttribute('aria-current'); } });
document.addEventListener('visibilitychange', () => { if (!document.hidden) { render(); refresh(); } });
setInterval(() => { if (!document.hidden) { render(); refresh(); } }, 15000);
render(); refresh(true);


async function loadHistory() {
  const button = $('history-load'); button.disabled = true;
  put('history-note', 'Loading local history…');
  const controller = new AbortController(); const timeout = setTimeout(() => controller.abort(), 10000);
  const metric = $('history-metric').value;
  const to = Math.floor(Date.now() / 1000), from = to - 86400;
  try {
    const fetchJSON = async path => { const r = await fetch(path, { signal: controller.signal }); if (!r.ok) throw new Error('History unavailable'); return r.json(); };
    const [result, status] = await Promise.all([
      fetchJSON(`/api/history/samples?metric=${encodeURIComponent(metric)}&from=${from}&to=${to}&limit=2000`),
      fetchJSON('/api/history/status')
    ]);
    const rows = result.rows ?? [], segments = historySegments(rows, status.sample_interval_seconds);
    const points = segments.flat(); const host = $('history-chart'); host.replaceChildren();
    if (points.length) {
      const width = 640, height = 230, left = 60, top = 15, plotW = 560, plotH = 165;
      const min = Math.min(0, ...points.map(r => r.value)), max = Math.max(1, ...points.map(r => r.value));
      const x = t => left + (t - from) / (to - from) * plotW;
      const y = v => top + (max - v) / (max - min) * plotH;
      const chart = svgNode('svg', { viewBox: `0 0 ${width} ${height}`, role: 'img', 'aria-label': `${$('history-metric').selectedOptions[0].text}: last 24 hours. Gaps exclude unavailable and assumed-zero readings. Exact recent values are in the table below.` });
      for (const value of [min, (min + max) / 2, max]) {
        chart.append(svgNode('line', { x1: left, x2: left + plotW, y1: y(value), y2: y(value), class: 'chart-grid' }));
        const label = svgNode('text', { x: left - 8, y: y(value) + 5, 'text-anchor': 'end' }); label.textContent = Math.round(value); chart.append(label);
      }
      for (const part of segments) {
        if (part.length === 1) chart.append(svgNode('circle', { cx: x(part[0].sampled_at), cy: y(part[0].value), r: 3, class: 'history-point' }));
        else chart.append(svgNode('polyline', { points: part.map(r => `${x(r.sampled_at)},${y(r.value)}`).join(' '), class: 'history-line' }));
      }
      for (const t of [from, from + 43200, to]) { const label = svgNode('text', { x: x(t), y: 211, 'text-anchor': t === to ? 'end' : 'start' }); label.textContent = londonTime(t * 1000); chart.append(label); }
      host.append(chart);
    } else host.append(make('p', 'No plottable readings yet. Collection runs independently of this dashboard.', 'chart-empty'));
    const tbody = $('history-body'); tbody.replaceChildren();
    for (const r of rows.slice(-120).reverse()) {
      const row = make('tr');
      for (const value of [londonTime(r.sampled_at * 1000), finite(r.value) ? `${r.value.toFixed(1)} ${r.unit ?? ''}` : '—', humanStatus(r.status), londonTime(r.observed_at)]) row.append(make('td', value));
      tbody.append(row);
    }
    put('history-note', `${rows.length} samples in the last 24 hours · ${status.retention_days} day retention · ${status.sample_interval_seconds}s sampling. ${result.truncated ? 'Result truncated; narrow the API time range. ' : ''}Assumed-zero and unavailable readings leave chart gaps. Calculated readings and last-known battery SOC retain their quality labels. Loaded ${londonTime(Date.now())}.`);
  } catch {
    $('history-chart').replaceChildren(); $('history-body').replaceChildren();
    put('history-note', 'History could not be loaded. Try again; live readings remain available.');
  } finally { clearTimeout(timeout); button.disabled = false; }
}
$('history-load').addEventListener('click', loadHistory);
$('history-metric').addEventListener('change', loadHistory);


function costsRender(now) {
  const payload = data('costs');
  const money = value => finite(value) ? new Intl.NumberFormat('en-GB', { style: 'currency', currency: 'GBP' }).format(value) : '—';
  const dateLabel = value => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(value ?? '')) return 'Date unavailable';
    return new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', day: 'numeric', month: 'short' }).format(new Date(`${value}T12:00:00Z`));
  };
  put('today-cost-total', money(todayCostTotal(payload, now)));
  const body = $('costs-body'); body.replaceChildren();
  for (const [fuel, label] of [['electricity', 'Electricity import'], ['gas', 'Gas']]) {
    const cost = costReading(payload, `${fuel}_today_cost`, now), consumption = costReading(payload, `${fuel}_today_consumption`, now), standing = costReading(payload, `${fuel}_standing_charge`, now);
    const row = make('tr'); row.append(make('th', label)); row.firstChild.scope = 'row';
    for (const text of [money(cost?.value), consumption ? `${consumption.value.toFixed(3)} kWh${consumption.source_metadata?.is_estimated ? ' (estimated)' : ''}` : '—', money(standing?.value)]) row.append(make('td', text));
    body.append(row);
  }
  const demand = costReading(payload, 'electricity_meter_demand', now);
  put('meter-demand', demand ? `${power(demand.value)} · source report ${londonTime(demand.reading.observed_at)}` : 'Unavailable');
  const previous = $('costs-previous'); previous.replaceChildren();
  for (const [fuel, label] of [['electricity', 'Electricity'], ['gas', 'Gas']]) {
    const cost = costReading(payload, `${fuel}_previous_cost`, now), consumption = costReading(payload, `${fuel}_previous_consumption`, now);
    previous.append(make('p', `${label}: ${cost ? `${money(cost.value)} for ${dateLabel(cost.period_day)}${cost.status === 'delayed_period' ? ' · delayed report' : ''}` : 'Cost unavailable'}; ${consumption ? `${consumption.value.toFixed(3)} kWh for ${dateLabel(consumption.period_day)}${consumption.source_metadata?.is_estimated ? ' · estimated' : ''}` : 'consumption unavailable'}.`));
  }
  const reports = $('costs-reports'); reports.replaceChildren();
  for (const [key, entry] of Object.entries(payload?.readings ?? {})) {
    const day = entry.period_day ? ` · covers ${dateLabel(entry.period_day)}` : '';
    const row = make('tr');
    const stamp = Date.parse(entry.source_timestamps?.observed_at);
    const report = Number.isFinite(stamp) ? new Intl.DateTimeFormat('en-GB', { timeZone: 'Europe/London', dateStyle: 'short', timeStyle: 'short' }).format(stamp) : '—';
    for (const text of [key.replaceAll('_', ' '), `${entry.status?.replaceAll('_', ' ') ?? 'Unavailable'}${day}`, report]) row.append(make('td', text));
    reports.append(row);
  }
  put('costs-quality', payload ? 'Totals include standing charges already. Both fuels must report today before a combined total is shown. Reports can be delayed or revised; this is not a final bill.' : 'Cost readings unavailable. Check the local Octopus sensor mappings.');
  if (!$('savings-result').hidden) renderSavingsStanding(now);
}

async function loadModelling() {
 const button = $('modelling-load'); if (button.disabled || document.hidden) return;
 button.disabled = true; button.setAttribute('aria-busy', 'true');
 const controller = new AbortController(); const timer = setTimeout(() => controller.abort(), 15000);
 put('modelling-status', 'Reading saved history…');
 try {
  const response = await fetch('/api/modelling/summary', { signal: controller.signal });
  if (!response.ok) throw new Error('unavailable');
  const m = await response.json(); const host = $('modelling-result'); host.replaceChildren();
  renderModelling(host, m);
  put('modelling-status', `Saved-history model as of ${londonTime(m.as_of)}. Load again to refresh; results cached for 60 seconds.`);
 } catch { $('modelling-result').replaceChildren(); put('modelling-status', 'Modelling unavailable. Saved history may be busy; try again.'); }
 finally { clearTimeout(timer); button.disabled = false; button.setAttribute('aria-busy', 'false'); }
}
$('modelling-load').addEventListener('click', loadModelling);

const plannerWeekday = new Intl.DateTimeFormat('en-GB', { weekday: 'short', timeZone: 'UTC' });
const plannerDate = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short', timeZone: 'UTC' });
const plannerFullDate = new Intl.DateTimeFormat('en-GB', {
  weekday: 'long', day: 'numeric', month: 'long', timeZone: 'UTC',
});
const plannerLondonDate = new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/London' });
const plannerWeatherTime = new Intl.DateTimeFormat('en-GB', {
  timeZone: 'Europe/London', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit',
});
const plannerWeatherIcons = { sun: 'sun', cloud: 'cloud', rain: 'rain', fog: 'fog', snow: 'snow', storm: 'bolt' };
const plannerMobile = matchMedia('(max-width: 600px)');
const plannerDays = new Map();
const plannerEditor = $('planner-editor');
const plannerEditorBody = $('planner-editor-body');
const plannerClose = $('planner-close');
let plannerSelected;
let plannerSaving = false;
let plannerCheckedDate;
let plannerWeatherRefreshAt = Infinity;
let plannerLoading = false;

function plannerIcon(name) {
  const icon = svgNode('svg', { 'aria-hidden': 'true', focusable: 'false' });
  icon.append(svgNode('use', { href: `#i-${name}` }));
  return icon;
}

function positionPlannerEditor() {
  if (!plannerSelected || plannerEditor.contains(document.activeElement) && plannerSaving) return;
  const focused = plannerEditor.contains(document.activeElement) ? document.activeElement : null;
  if (plannerMobile.matches) plannerSelected.button.after(plannerEditor);
  else $('planner-days').append(plannerEditor);
  focused?.focus({ preventScroll: true });
}

function selectPlannerDay(day, restoreFocus = true) {
  if (plannerSaving) return;
  const previous = plannerSelected;
  previous?.button.setAttribute('aria-expanded', 'false');
  plannerSelected = day === previous ? undefined : day;
  plannerEditor.hidden = !plannerSelected;
  if (!plannerSelected) {
    plannerEditorBody.replaceChildren();
    if (restoreFocus) previous?.button.focus();
    return;
  }
  plannerSelected.button.setAttribute('aria-expanded', 'true');
  put('planner-editor-title', plannerSelected.title);
  plannerEditorBody.replaceChildren(plannerSelected.form);
  positionPlannerEditor();
  $('planner-editor-title').focus();
}

function plannerField(label, control) {
  const field = make('label', label, 'planner-field');
  field.append(control);
  return field;
}

function plannerDay(day) {
  const date = new Date(day.date);
  const title = plannerFullDate.format(date);
  const button = make('button', undefined, 'planner-day');
  button.type = 'button';
  button.setAttribute('aria-expanded', 'false');
  button.setAttribute('aria-controls', 'planner-editor');
  const dateLabel = make('time', undefined, 'planner-date');
  dateLabel.dateTime = day.date;
  dateLabel.append(make('strong', plannerWeekday.format(date)), make('span', plannerDate.format(date)));
  const heading = make('span', undefined, 'planner-day-heading');
  const weather = make('span', undefined, 'planner-day-weather');
  weather.hidden = true;
  heading.append(dateLabel);
  let weatherKey;
  function renderWeather(enabled, forecast) {
    if (forecast?.date !== day.date) forecast = null;
    const label = forecast?.condition;
    const temperatures = [forecast?.max_c, forecast?.min_c];
    const icon = plannerWeatherIcons[forecast?.icon];
    const partlyCloudy = icon === 'cloud' && forecast?.weather_code === 2;
    const key = JSON.stringify([enabled, label, icon, partlyCloudy, ...temperatures]);
    if (key === weatherKey) return;
    weatherKey = key;
    weather.hidden = !enabled;
    if (!enabled) {
      weather.replaceChildren();
      return;
    }

    const artwork = make('span', undefined, 'planner-weather-icon');
    artwork.dataset.weatherIcon = partlyCloudy ? 'partly-cloudy' : icon ?? '';
    if (partlyCloudy) artwork.append(plannerIcon('sun'));
    if (icon) artwork.append(plannerIcon(icon));

    const details = make('span', undefined, 'planner-weather-details');
    const hasTemperature = temperatures.some(Number.isFinite);
    if (hasTemperature) {
      const format = value => Number.isFinite(value) ? `${Math.round(value)}°` : '—';
      const summary = make('strong', undefined, 'planner-weather-temperatures');
      summary.append(format(temperatures[0]), make('span', '/'), format(temperatures[1]));
      summary.setAttribute('aria-hidden', 'true');
      const spoken = temperatures.map(value => Number.isFinite(value) ? `${Math.round(value)} degrees Celsius` : 'unavailable');
      details.append(summary, make('span', `High ${spoken[0]}, low ${spoken[1]}`, 'planner-visually-hidden'));
    }
    details.append(make('span', label ?? 'Weather unavailable', 'planner-weather-condition'));
    weather.replaceChildren(artwork, details);
  }
  const chevron = plannerIcon('chevron');
  chevron.classList.add('planner-chevron');
  const indicator = make('span', undefined, 'planner-indicator');
  indicator.setAttribute('aria-hidden', 'true');
  const usage = make('span', undefined, 'planner-day-usage');
  const score = make('strong');
  const description = make('span');
  const demand = make('span', undefined, 'planner-demand');
  const demandValue = make('strong');
  demand.append(demandValue, make('span', 'Expected demand'));
  usage.append(score, description, demand);
  const kind = make('span', undefined, 'planner-kind');
  const bolt = plannerIcon('bolt');
  bolt.classList.add('yellow');
  const free = make('span', undefined, 'planner-free');
  free.append(bolt, make('span', 'Free electricity windows', 'planner-visually-hidden'));
  const draft = make('span', 'Unsaved', 'planner-draft');
  draft.hidden = true;
  button.append(heading, chevron, weather, indicator, usage, kind, free, draft);

  const form = make('form', undefined, 'planner-form');
  const fields = make('fieldset', undefined, 'planner-fields');
  fields.setAttribute('aria-label', `Plan for ${title}`);
  const entry = { button, form, title, draft, renderWeather };
  button.addEventListener('click', () => selectPlannerDay(entry));

  const ratingField = make('fieldset', undefined, 'planner-rating');
  const rating = make('input');
  Object.assign(rating, { type: 'range', min: '0', max: '10', step: '1', value: day.usage_rating ?? 0 });
  rating.setAttribute('aria-label', 'Expected usage, 0 to 10');
  const ratingEnabled = make('input');
  Object.assign(ratingEnabled, { type: 'checkbox', checked: day.usage_rating !== null });
  const ratingOutput = make('span', undefined, 'planner-rating-output');
  const ticks = make('div', undefined, 'planner-rating-ticks');
  ticks.setAttribute('aria-hidden', 'true');
  ticks.append(...[0, 5, 10].map(tick => make('span', tick)));
  ratingField.append(make('legend', 'Expected usage'), ratingOutput,
    plannerField('Set usage rating', ratingEnabled), rating, ticks);

  function updateRating() {
    const value = ratingEnabled.checked ? rating.valueAsNumber : null;
    const band = plannerUsage(value);
    rating.disabled = value === null;
    ratingField.dataset.usage = band.colour;
    ratingOutput.textContent = value === null ? band.label : `${value}/10 · ${band.label}`;
    rating.setAttribute('aria-valuetext', ratingOutput.textContent);
  }

  updateRating();
  rating.addEventListener('input', updateRating);
  ratingEnabled.addEventListener('input', updateRating);

  const type = make('select');
  const suggestedType = plannerDayTypes[day.suggested_day_type];
  type.add(new Option(suggestedType ? `Suggested · ${suggestedType.label}` : 'Not set', ''));
  for (const [value, { label }] of Object.entries(plannerDayTypes)) type.add(new Option(label, value));
  type.value = day.day_type ?? '';
  const notes = make('textarea');
  Object.assign(notes, { rows: 2, maxLength: 1000, value: day.notes });
  const typeField = plannerField('Day type', type);
  const notesField = plannerField('Notes (optional)', notes);
  notesField.classList.add('planner-wide');

  const windows = make('fieldset', undefined, 'planner-windows planner-wide');
  const windowList = make('div', undefined, 'planner-window-list');
  const addWindow = make('button', 'Add window');
  addWindow.type = 'button';
  const windowTitle = make('legend');
  const windowBolt = plannerIcon('bolt');
  windowBolt.classList.add('yellow');
  windowTitle.append(windowBolt, 'Free electricity windows (optional)');
  windows.append(windowTitle, windowList, addWindow);

  function appendWindow(window = {}) {
    const row = make('fieldset', undefined, 'planner-window');
    const start = make('input');
    const end = make('input');
    for (const [input, value] of [[start, window.start], [end, window.end]]) {
      Object.assign(input, { type: 'time', required: true, value: value ?? '' });
    }
    const remove = make('button', 'Remove window');
    remove.type = 'button';
    remove.addEventListener('click', () => {
      const next = row.nextElementSibling?.querySelector('input');
      row.remove();
      addWindow.disabled = false;
      numberWindows();
      markDraft();
      (next ?? addWindow).focus();
    });
    row.append(make('legend'), plannerField('Start', start), plannerField('End', end), remove);
    windowList.append(row);
    addWindow.disabled = windowList.children.length >= 24;
    numberWindows();
    return start;
  }

  function numberWindows() {
    Array.from(windowList.children).forEach((row, index) => {
      row.firstElementChild.textContent = `Window ${index + 1}`;
      row.querySelector('button').setAttribute('aria-label', `Remove window ${index + 1}`);
    });
  }

  function describe(plan) {
    const band = plannerUsage(plan.usage_rating);
    button.dataset.usage = band.colour;
    score.textContent = plan.usage_rating === null ? '—' : `${plan.usage_rating}/10`;
    description.textContent = band.label;
    const demandLabel = plannerDemandLabel(plan.expected_demand_kwh);
    demand.hidden = !demandLabel;
    demandValue.textContent = demandLabel;
    const savedType = plannerDayTypes[plan.day_type];
    const dayType = savedType ?? suggestedType;
    kind.replaceChildren();
    if (dayType) kind.append(plannerIcon(dayType.icon));
    kind.append(make('span', dayType ? (dayType.short ?? dayType.label) : 'Day type unset'));
    if (!savedType && suggestedType) {
      kind.append(make('span', 'Suggested', 'planner-suggestion'));
    }
    free.hidden = plan.free_windows.length === 0;
  }

  for (const window of day.free_windows) appendWindow(window);
  describe(day);
  addWindow.addEventListener('click', () => {
    appendWindow().focus();
    markDraft();
  });
  const savePlan = make('button', 'Save day');
  savePlan.type = 'submit';
  const result = make('p', '', 'small');
  result.setAttribute('role', 'status');
  const draftHelp = make('p', 'Save this day to keep your changes after reloading the dashboard.', 'small muted planner-wide');
  draftHelp.hidden = true;
  fields.append(ratingField, typeField, notesField, windows, draftHelp, savePlan, result);
  fields.addEventListener('input', markDraft);
  form.append(fields);

  function markDraft() {
    draft.hidden = false;
    draftHelp.hidden = false;
    result.textContent = '';
  }

  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (plannerSaving) return;
    const free_windows = Array.from(windowList.children, row => {
      const [start, end] = row.querySelectorAll('input');
      return { start: start.value, end: end.value };
    });
    const payload = {
      usage_rating: ratingEnabled.checked ? rating.valueAsNumber : null,
      day_type: type.value || null,
      notes: notes.value,
      free_windows,
    };
    plannerSaving = true;
    fields.disabled = true;
    plannerClose.disabled = true;
    for (const { button } of plannerDays.values()) button.setAttribute('aria-disabled', 'true');
    result.textContent = 'Saving…';
    let saved = false;
    try {
      const response = await fetch(`/api/planner/${day.date}`, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
        signal: AbortSignal.timeout(8000),
      });
      const body = await response.json();
      if (response.ok) {
        describe(body);
        windowList.replaceChildren();
        addWindow.disabled = false;
        for (const window of body.free_windows) appendWindow(window);
        draft.hidden = true;
        draftHelp.hidden = true;
        result.textContent = '';
        saved = true;
      } else {
        result.textContent = body.error ?? 'Could not save this plan. Try again.';
      }
    } catch {
      result.textContent = 'Could not confirm the save. Try again.';
    } finally {
      plannerSaving = false;
      fields.disabled = false;
      plannerClose.disabled = false;
      for (const { button } of plannerDays.values()) button.removeAttribute('aria-disabled');
      if (saved) {
        selectPlannerDay(undefined);
        put('planner-status', `Plan saved for ${title}.`);
      } else {
        positionPlannerEditor();
        if (document.activeElement === document.body) savePlan.focus();
      }
    }
  });

  return entry;
}

async function loadPlanner() {
  if (plannerLoading || plannerSaving) return;
  plannerLoading = true;
  const retry = $('planner-retry');
  const hadRetryFocus = document.activeElement === retry;
  let expiredDraft = false;
  retry.hidden = true;
  try {
    const response = await fetch('/api/planner', { cache: 'no-store', signal: AbortSignal.timeout(8000) });
    if (!response.ok) throw new Error('Planner unavailable');
    const { today, days, weather } = await response.json();
    if (plannerSaving) return;
    const dates = new Set(days.map(day => day.date));
    for (const [date, entry] of plannerDays) {
      if (!dates.has(date)) {
        expiredDraft ||= !entry.draft.hidden;
        if (plannerSelected === entry) selectPlannerDay(undefined, false);
        entry.button.remove();
        plannerDays.delete(date);
      }
    }
    for (const day of days) {
      let entry = plannerDays.get(day.date);
      if (!entry) {
        entry = plannerDay(day);
        plannerDays.set(day.date, entry);
        $('planner-days').append(entry.button);
      }
      entry.renderWeather(Boolean(weather), day.weather);
    }
    renderPlannerWeatherStatus(weather);
    if (plannerCheckedDate !== today) positionPlannerEditor();
    plannerCheckedDate = today;
    put('planner-status', expiredDraft ? 'A date with unsaved changes rolled out of the planner.' : '');
    if (hadRetryFocus) $('planner-days').querySelector('.planner-day')?.focus();
  } catch {
    put('planner-status', 'Could not load household plans. Try again.');
    retry.hidden = false;
    if (Number.isFinite(plannerWeatherRefreshAt)) plannerWeatherRefreshAt = Date.now() + 5 * 60000;
    if (hadRetryFocus) retry.focus();
  } finally {
    plannerLoading = false;
  }
}

function renderPlannerWeatherStatus(weather) {
  $('planner-weather-meta').hidden = !weather;
  plannerWeatherRefreshAt = Infinity;
  if (!weather) return;
  put('planner-weather-location', weather.location);
  const refreshed = weather.last_success_at && new Date(weather.last_success_at);
  const time = refreshed ? plannerWeatherTime.format(refreshed) : null;
  const status = {
    fresh: time ? `Updated ${time}` : 'Forecast available',
    stale: `Updated ${time} · May be outdated`,
    expired: `Updated ${time} · Forecast expired`,
    unavailable: 'Forecast unavailable',
  };
  put('planner-weather-updated', ` · ${status[weather.freshness] ?? status.unavailable}`);
  const due = Date.parse(weather.next_attempt_at);
  plannerWeatherRefreshAt = Math.max(Date.now() + 5 * 60000, Number.isFinite(due) ? due + 60000 : 0);
}

function checkPlannerDate() {
  if (!document.hidden && (plannerCheckedDate !== plannerLondonDate.format(new Date())
    || Date.now() >= plannerWeatherRefreshAt)) loadPlanner();
}

const legendBands = [...plannerUsageBands, plannerUsage(null)];
let legendStart = 0;
for (const { max, colour, label } of legendBands) {
  const item = make('li', max === undefined ? label : `${legendStart}–${max} ${label}`);
  item.dataset.usage = colour;
  $('planner-legend').append(item);
  legendStart = max + 1;
}
plannerClose.addEventListener('click', () => selectPlannerDay(undefined));
plannerEditor.addEventListener('keydown', event => {
  if (event.key === 'Escape' && !event.defaultPrevented) selectPlannerDay(undefined);
});
plannerMobile.addEventListener('change', positionPlannerEditor);
$('planner-retry').addEventListener('click', loadPlanner);
document.addEventListener('visibilitychange', checkPlannerDate);
setInterval(checkPlannerDate, 15000);
loadPlanner();

const demandAccuracyDate = new Intl.DateTimeFormat('en-GB', {
  day: 'numeric', month: 'short', year: 'numeric', timeZone: 'UTC',
});
const demandAccuracyStatus = {
  complete: 'Complete',
  provisional: 'Provisional · awaiting late readings',
  incomplete: 'Incomplete readings',
  unavailable: 'Actual unavailable',
  pending: 'Awaiting reconciliation',
};

function drawDemandAccuracy(days) {
  const host = $('demand-accuracy-chart');
  const peak = Math.max(-Infinity, ...days.flatMap(day =>
    [day.forecast?.expected_demand_kwh, day.actual_demand_kwh].filter(Number.isFinite)));
  $('demand-accuracy-figure').hidden = !Number.isFinite(peak);
  if (!Number.isFinite(peak)) {
    host.replaceChildren();
    return;
  }

  const top = 20;
  const left = 45;
  const plotHeight = 150;
  const width = Math.max(440, days.length * 24 + left + 25);
  const height = top + plotHeight + 30;
  const step = (width - left - 12) / days.length;
  const barWidth = Math.min(18, step * .28);
  const scale = Math.max(1, peak);
  const bottom = top + plotHeight;
  const y = value => bottom - value / scale * plotHeight;
  const chart = svgNode('svg', {
    viewBox: `0 0 ${width} ${height}`, width, role: 'img',
    'aria-label': 'Daily predicted and actual household electricity in kWh. Exact values are in the table.',
  });
  for (const fraction of [0, .5, 1]) {
    const value = scale * fraction;
    const axisY = y(value);
    chart.append(svgNode('line', { x1: left, x2: width - 12, y1: axisY, y2: axisY, class: 'chart-grid' }));
    const label = svgNode('text', { x: left - 6, y: axisY + 4, 'text-anchor': 'end' });
    label.textContent = value.toFixed(1);
    chart.append(label);
  }
  const spacing = Math.ceil(46 / step);
  for (const [index, day] of days.entries()) {
    const center = left + step * (index + .5);
    const date = new Date(day.date);
    for (const [className, value, x] of [
      ['demand-accuracy-predicted-bar', day.forecast?.expected_demand_kwh, center - barWidth - 2],
      ['demand-accuracy-actual-bar', day.actual_demand_kwh, center + 2],
    ]) {
      if (!Number.isFinite(value)) continue;
      chart.append(svgNode('rect', {
        x, y: Math.min(y(value), bottom - 1), width: barWidth,
        height: Math.max(1, bottom - y(value)), class: className,
      }));
    }
    if (index % spacing === 0) {
      const label = svgNode('text', { x: center, y: height - 8, 'text-anchor': 'middle' });
      label.textContent = plannerDate.format(date);
      chart.append(label);
    }
  }
  host.replaceChildren(chart);
}

function showDemandAccuracy({ summary, days }) {
  put('demand-accuracy-predicted', plannerDemandLabel(summary.average_predicted_kwh) || '—');
  put('demand-accuracy-actual', plannerDemandLabel(summary.average_actual_kwh) || '—');
  put('demand-accuracy-error', plannerDemandLabel(summary.mean_absolute_error_kwh) || '—');
  put('demand-accuracy-count', summary.valid_days);
  put('demand-accuracy-status', summary.valid_days > 0 ? '' :
    'Accuracy comparisons will appear when a completed London day has both a saved forecast and reliable actual readings.');
  drawDemandAccuracy(days);

  const displayNumber = (value, signed = false) => {
    if (!Number.isFinite(value)) return '—';
    const rounded = value.toFixed(1);
    if (Number(rounded) === 0) return '0.0';
    return signed && value > 0 ? `+${rounded}` : rounded;
  };
  const rows = [...days].reverse().map(day => {
    const row = make('tr');
    const date = make('th', demandAccuracyDate.format(new Date(day.date)));
    date.scope = 'row';
    row.append(date);
    const type = plannerDayTypes[day.day_type];
    const status = demandAccuracyStatus[day.actual_status];
    const coverage = day.actual_status === 'incomplete' && day.covered_seconds !== null
      ? ` · ${Math.floor(100 * day.covered_seconds / day.day_seconds)}% coverage`
      : '';
    const recorded = !finite(day.actual_demand_kwh) && finite(day.recorded_kwh)
      ? ` · ${plannerDemandLabel(day.recorded_kwh)} recorded only` : '';
    const firstDay = day.partial_first_day ? ' · First recording day (partial)' : '';
    for (const value of [
      type?.label ?? '—',
      Number.isInteger(day.usage_rating) ? `${day.usage_rating}/10` : '—',
      displayNumber(day.forecast?.expected_demand_kwh),
      displayNumber(day.actual_demand_kwh),
      displayNumber(day.difference_kwh, true),
      displayNumber(day.percentage_error, true),
      `${status}${coverage}${recorded}${firstDay}${day.forecast ? '' : ' · No forecast'}`,
    ]) row.append(make('td', value));
    return row;
  });
  $('demand-accuracy-days').replaceChildren(...rows);
  $('demand-accuracy-content').hidden = false;
}

const demandAccuracyPeriod = $('demand-accuracy-period');
let demandAccuracyRequest;
async function loadDemandAccuracy() {
  demandAccuracyRequest?.abort();
  const request = new AbortController();
  demandAccuracyRequest = request;
  $('demand-accuracy-content').hidden = true;
  $('demand-accuracy-refresh').disabled = true;
  put('demand-accuracy-status', 'Loading completed days…');
  try {
    const response = await fetch(`/api/demand-accuracy?days=${demandAccuracyPeriod.value}`, {
      cache: 'no-store', signal: AbortSignal.any([request.signal, AbortSignal.timeout(8000)]),
    });
    if (!response.ok) throw new Error('Accuracy unavailable');
    const report = await response.json();
    if (demandAccuracyRequest === request) showDemandAccuracy(report);
  } catch {
    if (demandAccuracyRequest === request) put('demand-accuracy-status', 'Could not load household demand accuracy. Try refreshing.');
  } finally {
    if (demandAccuracyRequest === request) $('demand-accuracy-refresh').disabled = false;
  }
}
demandAccuracyPeriod.addEventListener('change', loadDemandAccuracy);
$('demand-accuracy-refresh').addEventListener('click', loadDemandAccuracy);
loadDemandAccuracy();

// Read persisted accounting only on navigation/explicit refresh. No interval polling.
let savingsOffset = 0;
let savingsController = null;
let savingsLoaded = false;
const savingsDate = (epoch, withTime = false) => finite(epoch) ? new Intl.DateTimeFormat('en-GB', {
  timeZone:'Europe/London', dateStyle:'medium', ...(withTime ? {timeStyle:'short'} : {})
}).format(epoch*1000) : '—';
const savingsDuration = seconds => finite(seconds) ? `${(seconds/3600).toFixed(1)} h` : '—';
function showSavings(report) {
  const view = savingsDisplay(report);
  if (!view) throw new Error('Invalid report');
  const { coverage:c, financial:f } = report;
  const firstDate=savingsDate(report.calendar_start_at), lastDate=savingsDate(report.calendar_end_at-1);
  put('savings-range', `${firstDate===lastDate ? firstDate : firstDate+' – '+lastDate} · Europe/London`);
  const reportStatus=report.status === 'empty' ? 'No finalized accounting records in this period.' : report.status === 'complete' ? 'Full comparable coverage for the selected period.' : 'Partial coverage · only recorded comparable periods are counted.';
  const mixedMethods=Array.isArray(report.methodology_versions) && report.methodology_versions.length>1;
  put('savings-status',reportStatus+(mixedMethods ? ' · Mixed accounting methodology versions (different telemetry coverage policies).' : ''));
  for (const key of ['actual','counter','delta','percent','standalone']) put('savings-'+key,view[key]);
  put('savings-delta-label',view.label); put('savings-delta-note',view.note); $('savings-delta').dataset.direction=view.direction;
  const percent = c.comparison_percent;
  $('savings-coverage').hidden = !finite(percent);
  $('savings-coverage').value = finite(percent) ? Math.min(100,Math.max(0,percent)) : 0;
  put('savings-coverage-label',finite(percent) ? `${percent.toFixed(1)}% matched financial coverage since collection began within this period` : 'No eligible elapsed time');
  put('savings-quality', `Accounting started ${savingsDate(report.recording_started_at,true)}. Recorded through ${savingsDate(report.accounted_through_at,true)}. ${c.finalized_intervals} finalized intervals; ${c.complete_intervals} complete, ${c.partial_intervals} incomplete. Before collection: ${savingsDuration(c.before_collection_seconds)}; pending/missing completed intervals: ${savingsDuration(c.pending_or_missing_completed_seconds)}; current partial half-hour: ${savingsDuration(c.current_partial_seconds)}; missing tariff: ${savingsDuration(c.missing_tariff_seconds)}; missing comparable energy: ${savingsDuration(c.missing_comparable_energy_seconds)}; matched unchanged estimates: ${savingsDuration(c.unchanged_estimate_seconds)} (non-zero: ${savingsDuration(c.unchanged_nonzero_estimate_seconds)}); matched nighttime FIT estimates: ${savingsDuration(c.nighttime_fit_estimate_seconds)} (may overlap). Standalone priced grid coverage: ${savingsDuration(c.actual_expenditure_seconds)}.`);
  const labels = { household:'Household consumption',grid_import:'Grid import',grid_export:'Grid export (metered energy)',fit_ac:'FIT solar (AC)',hybrid_solar_dc:'Hybrid solar (DC)',total_solar_mixed_ac_dc:'Total solar (mixed AC/DC)',estimated_solar_ac_equivalent:'Estimated solar AC equivalent',battery_charge_reported:'Battery charge (inverter-reported)',battery_discharge_reported:'Battery discharge (inverter-reported)',counter:'Estimated grid import without battery' };
  const rows = Object.entries(labels).map(([key,label]) => {
    const item = key==='counter' ? report.estimated_no_battery_import : report.energy[key];
    const tr = make('tr'); const head=make('th',label); head.scope='row'; tr.append(head,make('td',finite(item?.kwh)?`${item.kwh.toFixed(3)} kWh`:'—'));
    const cov= c.eligible_elapsed_seconds>0 && finite(item?.covered_seconds) ? `${(100*item.covered_seconds/c.eligible_elapsed_seconds).toFixed(1)}%`:'—';
    tr.append(make('td',cov+(item?.nighttime_fit_estimate_seconds>0?' · nighttime estimate':'')+(item?.unchanged_nonzero_estimate_seconds>0?' · unchanged non-zero estimate':item?.unchanged_estimate_seconds>0?' · unchanged estimate':''))); return tr;
  }); $('savings-energy').replaceChildren(...rows);
  const soc = item => finite(item?.percent) ? `${item.percent.toFixed(0)}% · ${savingsDate(item.observed_at,true)}${item.unchanged?' · last known':''}` : 'Unavailable';
  put('savings-opening',soc(report.opening_soc)); put('savings-closing',soc(report.closing_soc));
  renderSavingsStanding(Date.now());
  put('savings-method', `Accounting versions: ${report.methodology_versions?.join(', ') || 'none'}; grid sources: ${report.grid_sources?.join(', ') || 'unavailable'}. Recorded hybrid DC-to-AC conversion factors: ${report.hybrid_dc_to_ac_factors?.join(', ') || 'unavailable'}. No battery efficiency assumed.`);
  $('savings-result').hidden=false;
}
function renderSavingsStanding(now) {
  const standing=costReading(data('costs'),'electricity_standing_charge',now);
  put('savings-standing',standing ? `Current reported electricity standing charge: ${new Intl.NumberFormat('en-GB',{style:'currency',currency:'GBP'}).format(standing.value)}/day (not a period total). Excluded from savings.` : 'Standing charges excluded. Period totals are unavailable here.');
}
async function loadSavings() {
  savingsController?.abort(); const controller=new AbortController(); savingsController=controller;
  const period=$('savings-period').value;
  $('savings-prev').disabled=period==='all' || savingsOffset>=100;
  $('savings-next').disabled=savingsOffset===0;
  $('savings-result').hidden=true; put('savings-status','Reading saved half-hour records…');
  $('savings-load').setAttribute('aria-busy','true');
  const timeout=setTimeout(()=>controller.abort(),45000);
  try {
    const response=await fetch(`/api/accounting/report?period=${period}&offset=${savingsOffset}`,{signal:controller.signal,cache:'no-store'});
    if (!response.ok) throw new Error('Report unavailable');
    const report=await response.json();
    if (savingsController!==controller) return;
    showSavings(report); savingsLoaded=true;
  } catch {
    if(savingsController===controller) { $('savings-result').hidden=true; put('savings-status','Savings report unavailable. Try Load / refresh report again.'); }
  } finally { clearTimeout(timeout); if(savingsController===controller) { savingsController=null; $('savings-load').setAttribute('aria-busy','false'); } }
}
$('savings-load').addEventListener('click',loadSavings);
$('savings-period').addEventListener('change',()=>{savingsOffset=0;loadSavings();});
$('savings-prev').addEventListener('click',()=>{if(savingsOffset<100){savingsOffset++;loadSavings();}});
$('savings-next').addEventListener('click',()=>{if(savingsOffset>0){savingsOffset--;loadSavings();}});
document.querySelector('nav a[href="#battery-savings"]').addEventListener('click',()=>{if(!savingsLoaded && !savingsController)loadSavings();});
if(location.hash==='#battery-savings') loadSavings();
