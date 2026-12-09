# Step 8a — Actual solar generation versus forecast

HEMS 0.5.2 shows recorded today-only actual generation and the difference
(actual minus latest available full-day Forecast.Solar forecast) beneath each
array. Combined actual, difference and percentage achieved are shown below
the forecast totals. Values are neutral and explicitly "recorded so far";
a negative difference during the day is not a failed forecast. No division
by zero; an absent forecast or actual is unavailable, not assumed zero.

## Confirmed mapping

Homeowner confirmed 8 December 2026: physical hybrid PV input 2 is NW;
input 1 is W. Forecast slots are independent of hardware input numbering.

| Forecast slot | Orientation | Existing accounting metric |
|---|---|---|
| fit | SW | fit_ac (sensor.solis_s6_gr1p_active_power) |
| hybrid_1 | NW | hybrid_pv_2_dc (sensor.solis_s6_eh1p_pv_power_2) |
| hybrid_2 | W | hybrid_pv_1_dc (sensor.solis_s6_eh1p_pv_power_1) |

This is the default for the standard entity IDs. A custom input mapping
requires explicit HEMS_SOLAR_NW_PV_INPUT=1 or 2; duplicate/unconfirmed
power entities or inconsistent stored source provenance are not accepted.
The raw history selector now labels physical inputs by number, avoiding the
previous reversed orientation label. The older modelling historical
forecast-accuracy view also assumed input 1 NW; it is outside this
today-only change and should be separately corrected before relying on it.

## Calculation and data quality

GET /api/solar-today reads only today's indexed accounting_intervals
primary-key range (at most 50 half-hours on a UK fall-back day). It includes
the current provisional and recently completed records as well as finalized
records; one row per slot, so finalization replaces rather than adds to the
provisional subtotal. No raw-minute scans, no new accumulation or historical
backfill, no schema change (v8), and no accounting-methodology change (v4).
Existing persisted records naturally survive restarts and the London date
boundary resets the display; no invented midnight baseline.

FIT is the recorded AC output. Hybrid input DC kWh is multiplied by the
factor saved with each accounting row (currently 0.96); raw DC totals,
factor(s), source entities and confidence counters remain available in the
API. Combined uses the pre-existing time-matched estimated AC-equivalent
metric, not the independent subtotals if their valid periods differ.
All sources must be present and mapped; missing shared periods are shown
as incomplete coverage, never padded or extrapolated. Coverage uses elapsed
London-day seconds including any missing time before collection began.
The last few seconds/minute of the live period may still await collection.

FIT active power direction and the approximately 20 W keep-alive consumption
remain unresolved from Step 8. No low-power threshold, sign change or
additional generation is inferred. Battery discharge is not solar generation.
The provisional DC-to-AC factor is not a measured efficiency.

The latest existing forecast API supplies today's displayed forecast.
Original pre-day and later revised forecast snapshots already remain in the
existing snapshots table; Step 8a does not rewrite or delete them or change
the historical accuracy dashboard.

The frontend polls only this local bounded API at the existing one-minute
cadence; no additional Home Assistant calls or faster collection/browser
timer. Unchanged displayed array figures do not rebuild their DOM.

Verification after a user-requested deployment:

```sh
curl -fsS http://127.0.0.1:3001/api/solar-today | jq
```

Confirm NW maps to pv2 and W maps to pv1, compare recorded values and
coverage with accounting slots. At midnight the previous day's values
disappear; new actuals become available only as new samples are integrated.
