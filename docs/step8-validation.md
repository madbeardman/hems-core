# Step 8 — Data and financial validation

**Audit date:** 5 December 2026, Europe/London. Production inspected read-only.
**Scope:** methodology v4, schema v7, with finalized v1–v3 records retained.
**Verdict:** arithmetic, accounting lifecycle and report reconciliation pass;
physical measurement accuracy is not yet fully established. No deployment,
backfill, retention, optimization, inverter control or accounting-method
change was made. A mixed-methodology dashboard notice is the only production
presentation correction proposed in this step.

## Evidence and methods

- Inspected `src/api/mod.rs`, `src/home_assistant/mod.rs`, `src/costs.rs`,
  `src/history.rs`, `src/power_history.rs`, `src/demand_today.rs`,
  `src/demand_accuracy.rs`, `src/accounting.rs`, `src/accounting/report.rs`,
  modelling factor settings and the Battery savings frontend.
- Read-only indexed production interval queries for 4–5 December; one-time
  targeted HA entity inventory and FIT history 07:00–17:10 on 5 December;
  previous-day supplier consumption retrieval. Original data was not modified.
- Read-only 17-hour sample diagnostic for representative conditions. A retained
  sanitized baseline is in [step8-baseline.json](step8-baseline.json).
- Explicit independent numerical fixtures, report calendar reconciliation,
  existing immutable finalization/reopen tests and an interrupted-transaction
  test. No production restart or outage was induced.
- The new validation script ran on Home-Core via stdin, without installation.

## Financial method and independent fixtures

The Home Mini signed power is preferred, positive import and negative export.
The complete confirmed Solis signed grid stream can substitute where needed;
a single source is selected for each interval. Signed linear segments are split
at zero crossings before separate import/export integration. Up to 120-second
sample gaps are accepted, larger gaps or failed/unavailable endpoints are not.
UTC half-hours are clipped at boundary timestamps. Tariffs are selected from
configured current/next Agile events for the exact UTC half-hour, latest
known revision, GBP/kWh inc VAT. No tariff extrapolation or early rounding.

No-battery estimated import at sample-segment resolution is
max(0, household W − FIT AC W − 0.96 × (hybrid PV1 DC W + PV2 DC W)).
Battery charging is not added to household demand; battery discharge and
hybrid AC are not added to PV. Actual grid expenditure includes grid charging
already. Costs compare on the common valid coverage only; standalone grid
cost can have wider coverage. PV timing matters; solar surplus cannot offset
a later shortfall. Observed generation is assumed fixed in the counterfactual;
curtailment/export-limitation effects are not estimated. Import cash difference
is not net profit or inventory-adjusted value.

| Independent fixture | Actual GBP | Without battery GBP | Difference GBP |
|---|---:|---:|---:|
| A: 1 kWh load, 0 grid, 60p, battery discharge | 0 | 0.60 | +0.60 |
| B: 0.2 kWh load, 2.7 kWh grid, 20p charging | 0.54 | 0.04 | −0.50 |
| C: 0.5 kWh load, 1 kWh usable solar, 30p | 0 | 0 | 0 |
| D: same charging as B, −10p | −0.27 | −0.02 | +0.25 |
| E: 1 kWh import, 25p, FIT missing | 0.25 | unavailable | unavailable |
| F: 1 kWh household and 1 kWh solar, 0→4 kW linear ramp; 40p | 0.10 | 0.10 | 0 |
| Solar + battery discharge, 1.5 kWh load, 0.78 kWh usable PV, 0.25 kWh import, 40p | 0.10 | 0.288 | +0.188 |
| PV charges battery while serving household, 30p | 0 | 0 | 0 |
| High load, 2.5 kWh household, 1 kWh import, 50p | 0.50 | 1.25 | +0.75 |

F independently gives positive and negative signed grid triangles of 0.25 kWh
each: 0.5 × 0.25 h × 2 kW. Net import would incorrectly be zero. All pass.
Existing tests cover missing tariffs, distinct source IDs, old/failed states,
prolonged unchanged zero/non-zero, skew, DST, leap/year boundaries and midnight
inventory. New report test sums non-overlapping days across month/year boundary;
+£0.40 and −£0.40 reconcile to £0, not the mean of their percentage reductions.
Transaction interruption rolls back both cursor and interval, then normal
finalization resumes; file-backed restart/late data tests remain passing.

Production arithmetic examples (exact saved rates):
- 4 Dec 23:30: 0.11025 kWh counterfactual × £0.3169 = £0.034938225;
  actual grid cost £0, matched difference £0.034938225.
- 5 Dec 03:30: grid 3.021575 kWh × £0.2817 = £0.8511776775;
  counterfactual 0.096925 kWh × £0.2817 = £0.0273037725;
  difference −£0.823873905.

Standing charges, FIT generation and 50% deemed export, paid metered export
and forgone export opportunity cost are excluded. Actual meter export kWh
is not automatically extra income. Opening and closing SOC are boundary
readings where available. Electricity purchased before midnight remains in
that day's import cost; later discharge reduces the later day's import.
Negative savings remain visible; no stored energy valuation or fixed battery
round-trip efficiency is introduced.

## Telemetry and physical measurement validation

Telemetry v4 accepts valid old numeric values after successful retrieval,
zero or non-zero; stores observation and retrieval separately; aligns identical
repeated states by retrieval; rejects failures, invalid values, missing
sources and distinct asynchronous reports. The explicit qualified nighttime
FIT zero is estimated, not measured; unavailable daylight is never zeroed.
The separate direct inverter-control/calibration path retains its existing
strict policies; no control was introduced or exercised in Step 8.
The optional historical scenario model remains stricter than reporting and
is not the same evidence base. Current HEMS samples are not a physical meter.

### FIT keep-alive — high priority, unresolved

User confirms the 20 W plateau is operating consumption. HEMS currently
normalizes FIT active power as nonnegative generation; accepted +20 W
therefore contributes positive solar and lowers estimated no-battery import.
A correction needs verified power direction and load boundary, not a 20 W
threshold. If the only error were +20 W generation instead of zero, 3h35m
would be about 0.072 kWh of possible generation overstatement; if the real
AC exchange is −20 W, sign and household boundary both matter.

Actual HA history on 5 Dec:
- Active power +20 W from 08:11:15 to 10:30:36 and again near shutdown.
- `sensor.solis_s6_gr1p_inverter_status`: numeric 2 at startup, 3 at
  08:16:56 through meaningful solar and the afternoon plateau, 0 at 16:36:55.
  `working_mode` 0 throughout awake period. These do not uniquely distinguish
  keep-alive from generation; numeric codes are not assigned undocumented meanings.
- `total_dc_output_power` during morning plateau: changes 7–47 W,
  median of recorded changes 23 W; afternoon 8–30 W, median 22 W.
  `dc_power_1`, `dc_voltage_1`, `dc_current_1` also exist.
- `energy_today`: remained 0 through 10:53 then increments in 0.1 kWh steps,
  last numeric 1.5 kWh at 14:52. `total_energy` 1557→1559 kWh at whole-kWh
  precision. These counters are too coarse for 20 W direction classification
  and are unavailable overnight. `total_generation_energy` was unavailable
  (brief unknown); `meter_ac_active_power_total` remained zero while awake
  even at 1320 W generation, so it is not a validated signed FIT branch meter.
  Candidate signed AC meter sensors are present, but wiring/sign not established.
- Manufacturer product-family specs report very low nighttime self-consumption,
  but that is not a proof of awake keep-alive direction. Do not infer actual
  branch import or export from the sign of this nonnegative HEMS channel.

Recommendation: validate a bidirectional AC meter on the FIT inverter branch
against the dedicated FIT generation meter/counter, with DC and status evidence
at dawn/dusk, and determine whether the hybrid household sensor includes that
draw and independent FIT output. Keep twilight unavailable data missing.
Obtain homeowner approval for any material source/sign/methodology change.

### Hybrid and household boundary — high priority, unresolved

Both confirmed hybrid PV DC inputs are present and separately integrated:
`sensor.solis_s6_eh1p_pv_power_1`, `sensor.solis_s6_eh1p_pv_power_2`.
Battery directional power entities and AC exchange are present. Hybrid AC
is signed (negative draws AC while grid charging); it includes battery flow
and is used only for diagnostics. Household load is currently the configured
`sensor.solis_s6_eh1p_household_load_power`. The diagnostic AC balance is
signed Solis grid + FIT AC + hybrid AC, excluding double-counted battery.
HA also exposes `household_load_today_energy` (6.8 kWh at 18:07) and total
household energy; HEMS finalized until 17:30 showed 6.522 kWh. Different times,
coverage and likely same inverter algorithm make this not independent proof.

A 5 Dec diagnostic compared same minute values with actual AC observations
within 30 seconds and age ≤60 seconds (nighttime qualified FIT zero allowed).
Median signed residual = household − Solis grid − FIT − hybrid AC:

| Operating state | Samples | Median residual | Median residual omitting FIT |
|---|---:|---:|---:|
| Low/zero solar, battery discharging | 12 | +10 W | +10 W |
| Grid charging | 77 | +125 W | +125 W |
| Solar, no reported battery flow | 22 | −97 W | +20 W |
| Solar, charging | 23 | −193 W | −35 W |
| High load with battery + import | 5 | −187 W | −88 W |

Example 13:23: household reported 0 W, FIT 280 W, grid 0 W, hybrid AC 100 W;
AC balance suggests 380 W at these sample times. Differences can involve
inverter calculation boundaries, asynchronous devices, conversion/self-use,
other circuits or meter placement; the diagnostic is not certified independent
metrology. This is evidence of a potential material household-load boundary
bias (especially when FIT is active), not proof of the correct replacement.
Do not switch to AC balance or add/subtract FIT power without reference
measurement and approval. The independent fixture confirms formula behavior,
not the physical validity of every sensor. Compare a dedicated consumer-unit
meter with simultaneous branch measurements during FIT-only, battery-only,
grid charging and solar charging conditions. This affects the credibility of
the no-battery counterfactual more than arithmetic accuracy.

Grid evidence: actual Home Mini sign is supported by the integration's
maintainer and observed negative W while exporting. Solis grid and Home Mini
can disagree, especially during rapid changes; only aligned contradictory held
states are excluded. Production preferred Home Mini. Live integration is
sampled and can miss short appliance spikes and meter settlement precision.

### Conversion factor — medium

Configured via `HEMS_PROJECTION_HYBRID_DC_TO_AC` default 0.96 in
`src/modelling/projection.rs`, passed unchanged into accounting and stored
alongside each record. It originated as a provisional solar conversion
assumption from the earlier modelling system, not calibrated battery efficiency.
Manufacturer EH1P family maximum/European test efficiency specs vary by model
and operating point and are not the installed-system's fixed field efficiency.

For 1.608825 kWh recorded hybrid DC on 5 Dec, changing 0.96 to 1.00 changes
the maximum usable AC by 0.064353 kWh; using the actual per-slot tariffs and
covered DC totals bounds impact on recorded counterfactual expenditure by
about £0.02569 (4 percentage-point difference), £0.01285 for 2 points.
This is a conservative sensitivity bound, not a replacement calculation.
At only five candidate aligned recent PV/no-battery-power samples the
instantaneous AC/DC ratio median was ~0.642; this is not a usable calibration
because of sparse data, power boundaries, standby/losses and asynchrony.
Prefer sustained PV-only periods with known load/output and independently
measured AC/DC energy, stratified by power level. Do not change factor yet.

## Supplier reconciliation — partial

Existing Octopus previous-accumulative consumption entity returned 48 half-hour
`charges` dated 4 Dec, total 2.701 kWh, last reset 4 Dec 00:00, retrieved
5 Dec 14:48. The integration documents previous-day supplier API data,
distinct from live Home Mini totals. Three full comparable intervals were
available after HEMS started; the first 22:00 interval was partial and excluded.

| 4 Dec slot | Octopus kWh | HEMS sampled import kWh | HEMS GBP |
|---|---:|---:|---:|
| 22:30 | 0 | 0 | 0 |
| 23:00 | 0 | 0.000178345 | 0.000056464 |
| 23:30 | 0 | 0 | 0 |

Observed difference ~0.178 Wh, below the supplier feed's reported precision.
No positive supplier-confirmed interval yet overlaps full HEMS coverage in
this comparison; this validates near-zero behavior only, not large imports.
5 Dec supplier records are expected after the day closes and the integration
updates. Full-day/charged-period reconciliation and bill-level validation
remain explicitly pending; no supplier data was added to HEMS history.

For repeatable comparison, view the previous-day Octopus consumption sensor
in HA Developer Tools → States; export its `charges` attribute with UTC
start/end and consumption, and match full finalized HEMS grid-import intervals
on exact UTC start/end. Exclude partial/missing coverage; compare nonzero
periods and total absolute error and cost independently. Never use current
Home Mini accumulated consumption as a settled bill.

## Coverage and methodology

At the 18:07:35 snapshot, all-history finalized 69,406 s, grid expenditure
69,240 s, matched 46,560 s, missing comparable energy 22,846 s, no missing
tariff, 39 finalized intervals. Elapsed eligible 71,663 s, 1,800 s awaiting
finalization and 457 s current partial; 64.97% of eligible elapsed time.
The finalized-only denominator is different. Before-collection 79,994 s is
reported separately. Estimated counters are subsets and may overlap.

At 18:11:34 the first version-4 finalized slot (17:30–18:00) appeared:
all individual metrics, comparable and tariff coverage 100%. That is one
nighttime slot, not a daytime reliability conclusion. Tomorrow's daylight
validation remains the relevant test.

| Method | Finalized slots | Eligible finalized s | Grid/household | FIT | Combined solar | Matched | Tariff |
|---|---:|---:|---:|---:|---:|---:|---:|
| v1 strict | 1 partial | 1,006 | 95.43% | 0% | 0% | 0% | 100% |
| v2 unchanged zero | 1 | 1,800 | 100% | 0% | 0% | 0% | 100% |
| v3 qualified night FIT | 37 | 66,600 | 99.82% | 74.95% | 72.79% | 69.91% | 100% |
| v4 unchanged numeric / stable alignment | 1 | 1,800 | 100% | 100% | 100% | 100% | 100% |

v3 battery charge 99.37%, discharge 99.82%, hybrid DC 95.41%. v1 and v2 sample
sizes are tiny. All methods use the same monetary formula and common
coverage, but different telemetry admission and estimated confidence.
Aggregation of recorded matched subtotals is mathematically valid; avoid
treating differences in coverage as changes in performance. For comparisons
use v4 separately until a new approved methodology is introduced. The UI now
flags mixed versions beside coverage, in addition to detailed version list.
No retroactive reclassification. Existing engineering monitoring targets:
grid/household ≥99.5%; battery/solar ≥99%; matched ≥98%; tariff 100%.
Observed coverage is separate from measurement confidence.

## Findings and disposition

| Severity | Finding | Action |
|---|---|---|
| Critical | No demonstrated arithmetic or stored-invariant failure in tested cases | Continue bounded validation; not a blanket accuracy certification |
| High | FIT +20 W keep-alive mapped as generation when accepted | Direction and boundary study; approval required before material change |
| High | Household sensor may omit independent FIT contribution and/or have other boundary differences | Independent metering and controlled operating comparisons before financial reliance |
| Medium | Supplier reconciliation only near-zero complete slots; full positive-import reconciliation outstanding | Repeat once delayed 5 Dec supplier records available |
| Medium | 0.96 factor is provisional; no independent field calibration | Sensitivity bound documented, no factor change |
| Medium | Coverage gaps (twilight, previous policy, true communication failure and asynchronous samples) | Monitor v4 daylight separately; do not fabricate data |
| Low | Mixed versions disclosure previously buried in detail | Visible warning added; no financial formula changed |
| Deferred | Inventory valuation, additional battery marginal savings, export opportunity modelling, raw storage optimization/health automation | Later approved scope only |

## Repeatable validation and pre-optimization baseline

From development Mac (script does not install files or modify Pi):

```sh
cd /Users/monster/development/ihd/hems-core
ssh home-core 'python3 - --days 2' < scripts/validate-accounting.py
ssh home-core 'sudo -n python3 - --days 2 --baseline' < scripts/validate-accounting.py
```

The script reads at most seven days / 400 interval records and the corresponding
daily reports by indexed APIs; 60-second API budget, per-request timeout.
Optional raw count uses read-only connection with 3-second progress deadline
per count. It prints PASS for arithmetic, WARN for coverage/operational
limitations and FAIL (exit 1) for invariant errors. No raw history scan for
routine validation, no HA calls, no recurring polling. Optional count is
explicit, bounded and only for the pre/post-optimization baseline.
Production 18:11 run: 0 invariant failures, 18 coverage warnings across older
methodologies, v4 100% for first slot. Optional baseline run also passed.

Fresh baseline 5 Dec 18:07:35 GMT (see sanitized JSON for representative
report totals, API timings and original units):

| Metric | Value |
|---|---:|
| DB size | 1,174.34 MiB |
| WAL size | 2.51 MiB |
| Disk available | 14.40 GiB |
| Raw samples | 992,970 (32,582 last 24h) |
| Accounting records | 41 (39 finalized) |
| Process RSS | 15.73 MiB |
| Lifetime process CPU | 0.3% |
| Available RAM | 678.02 MiB |
| System load 1/5/15 min | 0.105 / 0.200 / 0.421 |
| CPU temperature | 30.0°C |
| Throttling | 0x0 |
| Automatic restarts | 0 |
| Health API | 0.149 s |
| Accounting API | 0.007 s |
| Today / all-history report API | 0.019 / 0.019 s |

Service active since 17:57:22. Observational snapshots are not benchmark
averages; WAL and RSS varied on a second baseline run (3.97 MiB WAL, 18.82 MiB
RSS), as expected. Retain fixed report fixtures for optimization comparisons,
and repeat identical validation window and operational measurements. No VACUUM,
schema change, retention change or deletion performed.

## Results and readiness

Backend: 121 tests passed (including independent numeric and recovery cases).
Frontend: 30 tests passed; syntax checks and production build passed.
Production validator: zero invariant failures; historical coverage warnings as
expected. No regression identified in financial formulas, calendar boundaries,
record preservation or reporting arithmetic.

Ready to review Step 8 and use this as the Step 9 storage baseline once
approved. **Not yet certified for installer-facing savings or a second-battery
investment decision**: resolve or explicitly quantify the FIT direction
and household load boundary, reconcile positive supplier intervals, gather
v4 daylight coverage. Storage optimization is separate and not started.

References:
- [Octopus HA integration, current demand](https://bottlecapdave.github.io/HomeAssistant-OctopusEnergy/entities/electricity/#current-demand);
  [maintainer sign confirmation](https://github.com/BottlecapDave/HomeAssistant-OctopusEnergy/discussions/1040).
- [Octopus HA previous-day consumption documentation](https://bottlecapdave.github.io/HomeAssistant-OctopusEnergy/setup/energy_dashboard/).
- [Solis EH1P family product documentation](https://www.solisinverters.com/global/energy_storage_inverters8/3_6k_s6_l_vn.html);
  [Solis product-family technical specifications](https://cmsdata.solisinverters.com/uploads/file/Solis-Global-Brochure-V3%2C9.pdf#page=33).
