# Step 7 — battery savings reporting

The Battery savings navigation section reads the existing half-hour accounting
records on demand, with Today, This week (Monday start), This month, This year,
All recorded history, and previous-period navigation. All dates use Europe/London.
Only finalized intervals are aggregated; the current interval and finalization
grace period are explicitly outside the reported sums. There is no historical
backfill, no schema migration (v7), and no historical record changes. Step 7a advances new accounting calculations to methodology v4.

## API

GET `/api/accounting/report?period=today&offset=0` (period: today, week, month,
year, all; offset counts prior periods and must be zero for all). Monetary values
are GBP, energy kWh, timestamps UTC epoch seconds, and durations seconds.
Null means no supported estimate. Values are unrounded. Empty/partial/complete
states and all coverage counters accompany the totals.

Primary financial numbers sum **matched** actual and no-battery import costs
using the existing comparison kWh and exact VAT-inclusive rate, and sum the
stored signed cash difference. No new counterfactual is calculated. Negative
and zero savings and negative Agile prices are preserved. Percentage reduction
is provided only when matched counterfactual expenditure is strictly positive.
Standalone recorded actual import expenditure may have more coverage; it is
returned separately. Actual expenditure is sampled-power estimation, not a
supplier settlement bill. Both solar installations and their original
hybrid DC-to-AC factor are retained from Step 6.

Per-metric energy totals use recorded coverage independently and must not be
added across mismatched periods; raw mixed AC/DC solar and estimated AC
equivalent are labelled separately. Quality counters identify held-state coverage (including a separately counted
non-zero subset under methodology v4) and accepted nighttime FIT assumptions; these may overlap. Missing
telemetry, rate coverage and unfinalized/missing slots are separately reported.
Coverage denominator is elapsed eligible time since collection began inside
the selected calendar period; before-collection time is disclosed. No data is
extrapolated. Opening SOC requires the first eligible exact boundary and
closing SOC requires the last completed slot boundary; provenance is retained.

Standing charges, FIT generation/deemed export payments (50% deemed export),
metered export revenue and forgone export opportunity costs are excluded.
Current reported daily standing charge may be displayed from the existing
Octopus costs response, never projected into a historical period total. Metered
export energy is not automatically paid export. No inventory valuation or
efficiency assumption is introduced: energy purchased before a period may
supply later consumption. Longer reports better reflect the import cash benefit,
but assessing a second battery requires future marginal-capacity/inventory
analysis, not multiplying these figures by another battery.

## Performance and validation

Indexed primary-key range over finalized accounting rows only (one payload at
a time; no raw minute scans). File databases use a single separate read-only
WAL snapshot for reporting, not the collector mutex. Concurrent report requests
are rejected as busy. No automatic reporting polling, new HA reads, or schema,
retention or deployment changes. All-history work naturally grows with retained
half-hour records, so load/refresh is explicit.

After deployment, open Battery savings and load Today, Yesterday (Previous),
This week, This month, This year and All recorded history. Check the matched
actual, counterfactual and signed difference against the underlying finalized
intervals and inspect missing/estimated coverage. A current partial day will
show partial coverage. For API verification:

```sh
curl -fsS 'http://127.0.0.1:3001/api/accounting/report?period=today&offset=1' | jq
```
