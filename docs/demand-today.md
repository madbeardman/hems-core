# Household Demand Today (Phase A, Step 5)

## Source and method

The configured Home Assistant household-load power entity (`HEMS_HOUSEHOLD_ENTITY`) is the primary source. This is the Solis household load associated with the consumer-unit meter, as established in the existing site configuration. It reports watts and is intended to represent household load from all supply paths. No verified cumulative whole-house energy counter exists in the configured HEMS telemetry. The electricity tariff consumption readings are grid import and the separate AC balance is a diagnostic. Neither is used as a fallback. Solis's internal calculations and comprehensive coverage of every circuit cannot be independently verified from this feed alone; an incorrectly configured or physically incomplete meter will produce incomplete household estimates.

The existing household integration is shared with Demand Accuracy. Only valid, finite, non-negative watt readings from an identified entity qualify. Original source observation and fetch timestamps must satisfy the existing freshness policy. Two consecutive accepted points from the same entity are trapezoidally integrated using their stored UTC sample bucket times, with at most 120 seconds between points. Explicit invalid points break an interval; a change of source breaks it too. Intervals are clipped to Europe/London calendar midnight and converted from watt-seconds to kWh. No missing interval is extrapolated or counted as zero. A valid zero reading is distinct from missing telemetry. The normal 60-second sample interval supports the calculation; collection intervals above 120 seconds normally cannot produce a usable total. There is no cumulative counter whose resets need handling.

Today's displayed consumption is the subtotal of covered intervals. Data coverage is the share of elapsed local-day seconds covered as of report time. The API supplies the most recent accepted source observation and bucket timestamp. Stale or invalid recent readings, missing intervals and partial recording days are indicated explicitly. No partial total is used as a completed-day accuracy measurement. The percentage and remaining/above figures use the frozen daily forecast and recorded intervals only. There is no uniform consumption assumption or end-of-day extrapolation.

## Storage and API

Schema v6 adds `household_tracking` (a single immutable installation timestamp) and `household_live` (one indexed accumulator per local date). It also adds nullable `recorded_kwh` to `household_actuals`. The migration leaves prior accuracy records and planner rows in place. Step 5 begins at migration time; a first day begun after midnight is always partial. Raw samples from before the cutoff are excluded and older days are not reconciled by Step 5. Forecasts and their metadata remain in the existing planner rows, whose normal editing window ends at midnight. Historical forecasts without a known creation timestamp keep it unset.

The existing household sample insert and incremental accumulator commit in the same SQLite transaction. Normal inserts read the last and new household points through the existing metric/time index. Duplicate buckets are ignored, and a late point rebuilds only its own affected day (and the next day's initial interval if necessary). No dashboard call scans raw samples or writes to SQLite. The existing collector and frontend refresh loop are reused, with the compact `GET /api/demand-today` response refreshed every 60 seconds by the dashboard; no Home Assistant requests are added.

The endpoint returns date, day type, rating, frozen forecast and metadata, predicted/recorded kWh, percentage consumed, remaining and above-prediction kWh, elapsed and covered seconds, coverage percentage, measurement status, the latest accepted timestamps and recording start. Unavailable values and a percentage with a zero denominator are null.

The existing completed-day reconciliation runs after its two-hour grace period and writes the existing `household_actuals` row once per date, with retries for incomplete coverage as before. It uses the same integration method, including the final midnight boundary. `GET /api/demand-accuracy` additionally exposes the covered subtotal and a first-day partial flag. An incomplete day's actual stays null and is excluded from accuracy statistics. New daily results outlive raw sample retention. Existing completed historical rows remain immutable.

The raw sample timestamps, entity and quality provenance are preserved. Step 6 can reuse the shared interval-aware integration with half-hour UTC boundaries (mapped to local Agile periods) rather than summing grid or battery power into household consumption. It will need its own compact interval records before raw sample expiry if long-term interval reporting is required. Step 5 adds no energy costing, battery savings or controls.

## Roadmap

- Phase A Steps 1–4: weekly planner, quantifiable forecasts, forecast accuracy and weather.
- Step 5: live daily household demand tracking.
- Step 6: [half-hour energy and financial accounting](half-hour-accounting.md).
- Later (planned): battery savings analysis and advisory features.
