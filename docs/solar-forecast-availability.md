# Step 8b — Solar forecast availability

A solar forecast is accepted without a freshness-age cutoff when Home Assistant
returns a finite, nonnegative Wh or kWh reading and consistent source times.
Other telemetry validation is unchanged. Zero is a valid forecast.

Forecasts remain scoped to a London calendar date: source last_reported (or
last_updated when unavailable) plus the configured today/tomorrow horizon.
The source timestamps are not provider issuance timestamps. Forecast.Solar's
Home Assistant sensors get today and tomorrow values from coordinator estimates;
they are not guaranteed to publish at midnight. last_reported can advance even
when the numeric state and last_updated remain unchanged. A retrieval alone
does not establish a new calendar date.

After midnight the previous tomorrow forecast is eligible for today, while
tomorrow waits for a source report applicable to the new date. When a source
fails or has not rolled over, the latest valid snapshot for the relevant array
and date remains available and is marked cached. Historical snapshots are not
rewritten. Existing snapshots retain their original date attribution; older
HEMS versions may have missed valid values. No new database schema is needed.
The existing five-minute schedule collector is the only upstream reader;
dashboard requests use current observations and indexed snapshot lookups.
Provider issue time and explicit target date are not supplied by the standard
sensors, so report-date attribution assumes HA and the installation use
Europe/London. If HA never reports again or does not expose last_reported,
HEMS cannot distinguish an identical new-day forecast from a delayed old value
until there is evidence of rollover.

The actual generation methodology is unchanged. Cached forecasts remain
usable for comparisons; the frontend never relabels a past target date.
