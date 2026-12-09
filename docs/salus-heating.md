# Salus iT500 Phase 1 — read-only central heating

HEMS-Core 0.5.0 adds optional thermostat monitoring, separate from the optical
boiler activity monitor and the separate Heating Dashboard. Central heating
demand (A87) reports thermostat demand, not confirmation of burner operation
or domestic hot-water activity. No commands to change target, mode,
schedule, holiday, refresh mode F, or any other thermostat attribute exist.

## Configuration

Disabled by default. Use the same private configuration mechanism as existing
HEMS credentials: an ignored repository `.env` for local development or
`/etc/hems-core/hems-core.env` for the Pi service. Keep relevant file access
restricted. Do not commit or paste credentials in command history.

| Setting | Default | Description |
|---|---|---|
| SALUS_ENABLED | false | true enables the background task |
| SALUS_USERNAME | unset | Salus account username |
| SALUS_PASSWORD | unset | Account password; enter original, not pre-hashed |
| SALUS_DEVICE_ID | unset | Optional positive numeric ID; unique compatible device discovered otherwise |
| SALUS_POLL_INTERVAL_IDLE_SECONDS | 60 | Off, unknown or offline; 5–300 seconds |
| SALUS_POLL_INTERVAL_ACTIVE_SECONDS | 15 | Demand on; 5–300 and no higher than idle |
| SALUS_REQUEST_TIMEOUT_SECONDS | 20 | Per HTTP request, 1–120 seconds |
| SALUS_CONNECT_TIMEOUT_SECONDS | 10 | Connection timeout, 1–120 and no higher than request timeout |

Invalid configuration does not prevent HEMS from starting. The heating
section displays a configuration warning and the task is not started.
No credentials, account/device identifiers, request URLs containing tokens,
password hashes or raw response bodies appear in API responses or error logs.
The supplied fixed application Authorization identifier is protocol metadata,
not the account username or password. TLS verification is enabled; redirects
are disabled. MD5 is used solely because the legacy API requires the hash,
not as a general-purpose password storage algorithm.

## Polling and read-only protocol

A single task retains the session and selected device in memory. Discovery
accepts a unique type-1 device; multiple compatible devices require an
explicit device ID. The cloud requests are limited to authentication POST,
device discovery GET and attribute retrieval GET. Session fault 106 causes
one reauthentication/retry; the failed retry backs off. Credential errors,
malformed responses, timeouts and rate limiting are sanitized. Success resets
progressive backoff. Failures wait idle, 2× idle, etc., capped at five minutes;
valid provider Retry-After can exceed this cap (bounded to seven days).
Requests never overlap or queue. Response size is bounded (256 KiB), XML
parsing is namespace-aware with DTD/external entities disabled.
No forced refresh is requested. No real cloud requests are made in tests.

## API and display

`GET /api/heating` is a cached read-only endpoint; refreshes from any number
of dashboard clients never trigger a Salus cloud request. The response contains
`enabled`, `connection_status`, nullable `thermostat_online`, nullable
`heating_demand`, `current_temperature_c`, `target_temperature_c`,
`operating_mode`, `next_normal_session` (ISO 8601 London datetime,
target_c, source attribute), `last_successful_retrieval_at`,
`source_attribute_timestamps` by protocol name, `last_attempt_at`,
`polling_interval_seconds`, `request_timeout_seconds`, `freshness`,
`age_seconds`, `stale_after_seconds` (3600), and a sanitized `last_error`.
Disabled/misconfigured integration has no running poll interval.
Unknown states are null, never false or zero. Core temperatures and demand
are validated independently; malformed or missing schedules do not
invalidate otherwise useful readings. A successful usable response records
the retrieval timestamp independently of original millisecond attribute
timestamps; unchanged attribute age alone is not a communication failure.
Cached readings become stale only when the last successful retrieval is more than one hour old, regardless of polling interval. Connection failures and offline devices are reported immediately; retained readings are explicitly last-known until the one-hour threshold. An offline device is not assumed off. A service restart begins without a
cached cloud snapshot until the first successful retrieval.

The Overview section is hidden while disabled; when enabled it is immediately
below the four energy cards and above Household Demand Today. It uses the
existing refresh loop, adapting local cached reads to the backend interval.
No new graphs, schedule editor, control or additional polling timer.

A84 and A85 use hundredths °C; current and target are not inferred from one
another. A87 is 0/1; A88/A89/A90/S10 are interpreted as binary mode/override
flags. Unknown/missing override flags prevent claiming automatic mode.
A86, S09, S11 and S12 are recognised by the parser and their available source
timestamps preserved, but no unsupported schedule-type, frost or holiday
management semantics are applied. A00–A06 are the observed weekly programmes.
Each six-period sequence is validated for 24 ASCII characters, chronological
times, hour/minute and reasonable targets (5–35 °C).
Fractional digit tenths °C is a provisional interpretation, to verify on
the physical thermostat. No example schedule is a production default.
The next scheduled period means the next time, including identical
consecutive targets, not the next temperature change. All dates use
Europe/London; non-existent spring-forward periods are skipped and ambiguous
autumn wall-clock periods occur once at the earlier instant. The physical
thermostat's own DST behavior has not been confirmed. Missing intervening
days yield no guaranteed next session. In override or stale mode, the
next period is labelled next **normal** session, not guaranteed application.

## Historical data and migration

SQLite user_version 7 → 8 creates `heating_demand_observations` and its
timestamp index atomically. Existing telemetry/accounting remains unchanged,
including methodology version 4. Empty history while disabled. First valid
demand per service start, transitions, a 30-minute checkpoint and recovery
after failed/offline/unknown observations are stored. These are observation
times, not inferred exact switch times. Each includes original demand
attribute timestamp if available and current/target temperatures if valid.
A87 missing/unknown demand does not generate an invented off row.
A failed SQLite write retries on a later valid observation; no queue.
Only valid demand observations are saved, not the raw 99 attributes or
credentials. The separate long-term heating table is intentionally not
subject to the minute-telemetry prune; steady demand is at most 48 checkpoints
per day plus observed changes/recovery/startup. No heating cost or gas
calculation.

## Local tests

From the repository (no Salus credentials needed):

```sh
cargo test --locked
cargo fmt --all -- --check
cargo clippy --locked --all-targets
npm --prefix frontend test
npm --prefix frontend run check
npm --prefix frontend run build
cargo build --release --locked
```

Run locally with existing HA configuration and SALUS_ENABLED=false to
verify the section is hidden. The mocked Rust and frontend tests cover
enabled, failure, renewal and schedule states without real Salus credentials.

## Deployment on Home-Core

Do not deploy until reviewed; use the existing `./deploy-pi.sh` from the
HEMS-Core repository. It builds with the locked dependencies, backs up the
live database before activation, and verifies existing endpoints plus the
heating endpoint. The v8 migration is additive and atomic; the existing
deployment guard does not automatically roll back to a v7-only binary
after a schema change. Keep the pre-activation database backup and do not
downgrade/restore a live database without reviewing preservation of new data.

To enable monitoring, privately edit the existing service environment on
Home-Core (`sudoedit /etc/hems-core/hems-core.env`); set SALUS_ENABLED=true,
SALUS_USERNAME and SALUS_PASSWORD; optionally specify SALUS_DEVICE_ID if
discovery is ambiguous. Leave polling/timeouts at defaults initially.
The deployment restart loads the configuration. Alternatively if the new
binary is already deployed, restart only after configuration is saved.
No separate Heating Dashboard changes are required.

Verify on Home-Core:

```sh
curl -fsS http://127.0.0.1:3001/api/version | jq
curl -fsS http://127.0.0.1:3001/api/heating | jq
curl -fsS http://127.0.0.1:3001/api/history/status | jq '.database_schema_version'
```

After initial connection and a natural demand transition, optional read-only
history inspection:

```sh
sudo -n python3 - <<'PYTHON'
import sqlite3
with sqlite3.connect('file:/var/lib/hems-core/history.sqlite3?mode=ro',uri=True,timeout=3) as db:
    for row in db.execute('SELECT observed_at_ms,demand_on,source_updated_at_ms,temperature_c,target_c,kind FROM heating_demand_observations ORDER BY observed_at_ms DESC LIMIT 12'):
        print(row)
PYTHON
```

Confirm the five values against the device/app without modifying the thermostat.
Observe normal cloud freshness and battery life before any future forced
refresh or control release. Credentials and actual live cloud behavior
remain to be verified during authorized deployment.
