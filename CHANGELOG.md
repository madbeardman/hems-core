# HEMS-Core changelog

## 0.5.2 — 2026-12-08

- Display today’s recorded actual solar generation, forecast difference, combined forecast achievement and coverage using existing accounting records. Confirmed installation mapping: hybrid input 2 NW, input 1 W.

## 0.5.1 — 2026-12-08

- Salus readings become stale only after one hour without a successful retrieval. Actual connection failures and offline states remain immediately visible.

## 0.5.0 — 2026-12-07

- Added optional read-only Salus iT500 central heating monitoring, disabled by default.
- Added cached heating status API and a compact responsive Overview section.
- Added adaptive polling, session recovery, validated weekly programme decoding and London next-session calculation.
- Added SQLite schema v8 for observed heating-demand transitions and checkpoints; existing energy history and methodology are preserved.
- Updated secure configuration examples and deployment verification.

No thermostat writes, forced refresh, heating automation or heating financial calculations. See [Salus heating integration](docs/salus-heating.md).

## 0.4.4 — Previous release

Existing household planner, demand tracking, weather, energy accounting and battery savings reporting, including Step 8 validation.
