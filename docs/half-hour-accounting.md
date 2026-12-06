# Half-hour energy and financial accounting (Phase A, Step 6)

## Sources and boundaries

| Channel | Existing telemetry | Boundary |
|---|---|---|
| Household load | `HEMS_HOUSEHOLD_ENTITY` / `household` | Solis-reported consumer-unit load, same definition as Step 5 |
| Grid import and export | `HEMS_ELECTRICITY_METER_DEMAND_ENTITY` / `electricity_meter_demand` | Octopus Home Mini signed utility-meter demand |
| Grid fallback | confirmed `sensor.solis_s6_eh1p_grid_power_net` / `grid_net` | whole-property signed Solis AC grid reading |
| FIT PV | `fit_pv` | FIT inverter AC output |
| Hybrid PV | `hybrid_pv_1`, `hybrid_pv_2` | separate DC PV inputs; both included once |
| Hybrid net AC | `hybrid_ac` | AC inverter exchange, including battery flow; used only as a balance diagnostic |
| Battery | `charge_power_w`, `discharge_power_w`, `soc_percent` | validated Solis battery-reported power and SOC; AC/DC battery boundary unverified |
| Agile | existing current/next-day rates events, `prices` table | published VAT-inclusive GBP/kWh and UTC validity |

Home-Core's deployed sources were inspected on 4 December: Home Mini demand returned valid W, and the Agile rate feed reported GBP/kWh, VAT included. The integration documents that Home Mini demand is updated approximately each minute and can be negative during export. References: [electricity entities](https://bottlecapdave.github.io/HomeAssistant-OctopusEnergy/entities/electricity/#current-demand), [signed demand confirmation](https://github.com/BottlecapDave/HomeAssistant-OctopusEnergy/discussions/1040).

The Home Mini is preferred for the billing boundary. The interval uses one grid series, never a mixture: the complete confirmed Solis net series can replace an incomplete Home Mini series, and the source is recorded. Both source subtotals and their time-matched signed discrepancy are retained. Positive signed grid power is import; negative is export. Direct directional channels and inverter AC output are not added into grid or solar totals. The separately configured daily Octopus total is not a verified interval-boundary counter; the integration does expose additional consumption entities, but HEMS currently has no configured, validated completed-half-hour cumulative feed. No unconfirmed entity is introduced.

The Home Mini grid result is a sampled estimate of import expenditure; official billed settlement data may differ. The Solis household mapping is user-confirmed, but physical coverage of all circuits and the inverter's internal load calculation cannot be independently verified from the telemetry. Battery power boundary and conversion losses remain unknown. Before Step 6, battery top-level numeric values were already normalized by the adapter but their history records could omit units; newly collected battery samples now persist W or % with unchanged freshness and provenance. No old records are reclassified.

## Integration

Use the existing sample bucket UTC timestamps and Step 5's trapezoidal integration policy. Each sample must have a valid entity, a finite numeric value and correct unit, with its source observation 30 seconds ahead to 300 seconds behind the original fetch at most. Battery readings may have `fresh` or `future_within_tolerance` status. Under methodology v2, successfully retrieved unchanged zero states (including group-accepted zero) can contribute separately labelled estimated coverage. Explicitly invalid and failed readings do not contribute. Methodology v4 admits successfully retrieved valid unchanged nonzero power as estimated coverage and aligns repeated identical observations by retrieval time, preserving original report times. Methodology v3 additionally permits the specifically validated nighttime FIT zero assumption as estimated coverage. See [telemetry freshness](telemetry-freshness.md). Consecutive accepted points need the same entity and a gap of 1–120 seconds. Valid zero is energy evidence; missing data stays null. Intervals clip linearly at UTC :00/:30 boundaries. At signed zero crossings, integrate the positive/negative portion separately using its exact triangular area. No daily cumulative difference or counter reset handling is needed with the current power channels.

Each energy measure contains a covered subtotal in kWh, covered seconds, coverage percentage of the full 1,800-second period, and contributing source entity identifiers. Hybrid DC solar and raw total solar are integrated on the shared coverage of distinct confirmed PV inputs. The raw total mixes FIT AC and hybrid DC; a separate estimated AC-equivalent total is provided. AC balance discrepancy is household minus signed Solis net minus FIT AC minus hybrid net AC, on aligned common coverage. It is a diagnostic, not a replacement household value. SOC is the most recent valid point at or before a boundary (bucket age ≤120 seconds and source age ≤300 seconds, or explicitly retrieved unchanged SOC); the timestamp and entity are retained. The first interval has no SOC start when unavailable before recording commencement.

## Financial calculation

A price is selected only from an exact published Agile validity interval, using the latest revision known at calculation time from the configured current/next-day events, with current-day source preferred for a timestamp tie. New UTC slots exist even if the matching price has not arrived; a missing or misaligned rate stays null. This records the original revision ID, source, tariff, first-seen UTC time and rate. Stored VAT-inclusive GBP/kWh is also exposed as p/kWh by multiplication by 100.

- Actual import expenditure (GBP) = measured grid import kWh × VAT-inclusive GBP/kWh. This includes battery charging when it drew from the grid; battery charge is not added again.
- No-battery import power = max(0, household AC − FIT AC − (hybrid DC input 1 + input 2) × hybrid DC-to-AC conversion factor).
- No-battery expenditure = estimated no-battery import kWh × the same tariff.
- Cash expenditure difference = estimated no-battery expenditure − actual import expenditure.

The no-battery calculation intersects independent piecewise-linear household and solar streams at their shared UTC coverage, requires distinct entities and effective alignment skew ≤120 seconds (original reports for changing states, retrieval for qualified held states), and integrates the positive deficit before aggregating a tariff period. A sunny surplus at one time cannot offset a deficit later in the period. The factor reuses the existing `HEMS_PROJECTION_HYBRID_DC_TO_AC` default 0.96; this is a provisional conversion estimate, not a measured efficiency or a battery round-trip assumption. The actual PV output is held fixed; possible extra unobserved solar during clipping, export limiting or battery-dependent operation is not invented. Hybrid AC power is excluded from solar because it also carries battery flow.

Partial energy/cost subtotals are labelled recorded. The complete expenditure fields require the full 1,800 seconds for their respective source and a valid rate. The complete cash difference additionally requires full matched temporal coverage of actual and no-battery imports; partial cash difference uses matched coverage only. Financial coverage is zero when price is missing even if energy overlap is complete. Positive, zero and negative prices and cash differences are retained without per-interval currency rounding. Standing charges, export income and FIT generation/deemed export income are excluded. This is an import cash comparison, not net financial return or inventory-adjusted savings. Stored energy crosses tariff/day boundaries; SOC, battery flows and applicable acquisition-time tariffs are retained, but no opening inventory price or assumed battery efficiency is assigned.

Nighttime FIT zero is accepted solely for accounting estimates when recorded provenance confirms the fixed FIT AC entity, a successful HA retrieval of an explicitly unavailable state, and the existing below-civil-twilight policy. Under v4, two qualifying nighttime samples or an adjacent successfully retrieved numeric zero can contribute; nonzero transitions and failures leave gaps. No other assumed-zero source is accepted. Each affected energy measure and comparison exposes `nighttime_fit_estimate_seconds`, with separate comparison confidence labels for nighttime FIT alone or combined with unchanged zero or nonzero estimates. Actual grid import cost is independent of this assumption. If one of the three PV inputs lacks reliable or qualified estimated coverage, the complete no-battery comparison is withheld even when grid expenditure is available. Missing overnight comparison data must be excluded and reported as missing in Step 7 rather than treated as zero savings. Verify coverage and compare to official Octopus half-hour consumption/cost before relying on financial reporting.

## Lifecycle, storage and API

SQLite schema v7 adds `accounting_tracking` (commencement and durable next-finalize cursor) and `accounting_intervals` (UTC start primary key, end, London date indexed, calculation time, methodology version, finalization flag and compact JSON payload). The first interval/day may be partial. No intervals before the commencement period are processed, nor are pre-commencement samples used. Existing Step 5 recording and prior records remain intact.

The existing telemetry collector updates the current period once per normal collection cycle. Previous periods receive an initial closing calculation and finalize ten minutes after their end. At most four outstanding periods are finalized per tick after an outage; missed periods after commencement are retained as unavailable/incomplete if there is insufficient data. The watermark and records commit together, and final records are immutable. Late samples or rate revisions are considered until finalization; later revisions do not silently rewrite completed accounts. London spring and autumn days naturally contain 46 and 50 UTC slots.

Queries use existing metric/time and tariff/time indexes over one bounded half-hour plus two-minute endpoint margins. The live read API returns persisted records without integration or external polling. There are no UI polling changes, new HA requests, dependency changes, or additional processes. Finalized accounting rows persist beyond raw telemetry retention and are covered by the existing SQLite-consistent backups. Estimate roughly 50–100 MB per year for compact records at the configured site; actual size varies by source strings and coverage. The deployment free-space safeguard remains active.

- `GET /api/accounting`: commencement, status, current interval and latest completed-period record (which may still be awaiting finalization).
- `GET /api/accounting/intervals?from=...&to=...&limit=...`: UTC Unix-second range, from inclusive and to exclusive, ordered by interval start. Defaults to previous 24 hours and 48 rows, maximum range 31 days and 1,500 rows. Read-only.

### Example (synthetic, 30-minute interval)

At 28.17p/kWh, with 0.25 kWh measured grid import and 0.16 kWh estimated no-battery import, actual cost is £0.070425, estimated no-battery cost is £0.045072, and cash difference is −£0.025353. With missing comparison coverage, a complete cash difference would be null even if actual import cost is known.

## Roadmap

Step 6 supplies the records. Step 7 will add battery cash savings analysis (including matched coverage and negative differences); Step 8 will address later reporting/inventory-adjusted interpretation when specified. No financial dashboard, inventory valuation, payback, or inverter control is introduced here.
