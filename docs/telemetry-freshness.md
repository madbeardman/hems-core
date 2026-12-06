# Telemetry freshness (Steps 6a, 6b and 7a)

Home Assistant's last_reported (or last_updated if absent), last_changed and
last_updated are preserved. They describe HA's state, not a guaranteed device
heartbeat. A successful retrieval has its own fetched_at. When a valid state is
older than five minutes, display and recording retain it as unchanged; SOC is
last-known. Failed requests, unavailable/unknown states, invalid numeric values,
units and impossible timestamps stay distinguishable. No cached zero is invented.

Accounting and daily demand use the existing minute samples. Recent valid power
is integrated as before. Under accounting methodology v4, any valid unchanged
numeric state, zero or non-zero, can contribute estimated coverage with evidence
of successful, timely retrieval. Same-inverter FIT voltage activity is additional
confidence evidence, not a new AC observation or a mandatory requirement for
otherwise valid retrieved states. The original observation remains unchanged.

Two consecutive, successfully retrieved identical values from the identical HA
observation are recognized as stable even inside the 300-second recent-report
window. These and older unchanged states align by retrieval time. Distinct
recent observations retain their original alignment timestamps and the existing
120-second source-skew limit. The 120-second maximum interval sample gap is
unchanged. Grid accounting rejects estimated flows materially contradicted by
aligned independent grid evidence (>100 W); when confidence is equal both
contradictory held estimates are excluded. Missing or failed samples remain gaps.

The explicit nighttime FIT assumption is restricted to the confirmed FIT AC
entity, successful unavailable state and known site below civil twilight.
Step 6b permits this specific recorded assumption in estimated financial
comparisons. Step 7a accepts a transition between a qualified nighttime zero and
a successfully retrieved numeric zero, labelled as nighttime estimated coverage;
non-zero transitions and unavailable daylight remain gaps. Generic legacy zero
fallbacks remain excluded.

New financial records use methodology version 4 and expose total
`unchanged_estimate_seconds`, its subset `unchanged_nonzero_estimate_seconds`,
`nighttime_fit_estimate_seconds` and comparison confidence. The Step 7 report
aggregates these counters without rewriting previous versions. Finalized
accounting records are immutable, schema remains v7. The optional historical
scenario model remains conservative with its existing recent-report index.
Existing strict direct control validation and inverter/export calibration
controls are unchanged. No additional polling, schema migrations, historical
rewriting or backfill are required.

## FIT 20 W plateau — separate interpretation issue

The 4–5 December production audit found 242 and 213 group-accepted 20 W
samples respectively. These are positive active-power sensor values,
corroborated on 5 December by same-inverter voltage reports. That is no proof
of either exported AC watts or the inverter's internal keep-alive draw.
The configured household-load minus grid-net minus hybrid AC residual is not
a calibrated independent FIT meter and varied by tens of watts during these
periods. Preserve the reported 20 W rather than subtracting an offset,
changing its sign or treating it as zero. Confirm the exact active-power
register and sign with the device/integration documentation and, if possible,
compare a dedicated FIT AC generation meter or register and inverter DC input
at dawn/dusk before deciding on any separate correction.
