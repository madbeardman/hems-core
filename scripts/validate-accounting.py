#!/usr/bin/env python3
"""Read-only, bounded HEMS Step 8 financial and coverage validation.
Python 3.9+ standard library; no Home Assistant calls or credentials required.
Exit 1 on invariant failures, 0 on PASS/WARN. Run on Home-Core or via SSH.
"""
import argparse
import datetime as dt
import json
import math
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from collections import defaultdict
from decimal import Decimal
from zoneinfo import ZoneInfo

SLOT = 1800
LONDON = ZoneInfo("Europe/London")
TARGETS = {"grid_import": 99.5, "grid_export": 99.5, "household": 99.5,
           "battery_charge_reported": 99, "battery_discharge_reported": 99,
           "fit_ac": 99, "hybrid_solar_dc": 99, "total_solar_mixed_ac_dc": 99}


class Audit:
    def __init__(self):
        self.failures = 0
        self.warnings = 0

    def check(self, condition, label):
        if not condition:
            self.failures += 1
            print(f"FAIL {label}")

    def warn(self, label):
        self.warnings += 1
        print(f"WARN {label}")


def number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def dec(value):
    return Decimal(str(value))


def equal(actual, expected):
    if actual is None or expected is None:
        return actual is None and expected is None
    return number(actual) and number(expected) and abs(dec(actual) - dec(expected)) <= Decimal("0.00000001")


def day_bounds(day):
    start = dt.datetime.combine(day, dt.time.min, LONDON)
    end = dt.datetime.combine(day + dt.timedelta(days=1), dt.time.min, LONDON)
    return int(start.timestamp()), int(end.timestamp())


def aggregate(rows, started, from_at, to_at):
    """Independent aggregation of existing matched records, not a raw-data replay."""
    coverage = defaultdict(int)
    money = defaultdict(lambda: None)
    metrics = defaultdict(lambda: defaultdict(int))
    versions = set()
    def add_money(key, value):
        if money[key] is None:
            money[key] = Decimal(0)
        money[key] += value
    for r in rows:
        if not r.get("finalized") or not from_at <= r["start_at"] < to_at:
            continue
        duration = r["end_at"] - max(r["start_at"], started)
        if duration <= 0:
            continue
        versions.add(r["methodology_version"])
        coverage["finalized_intervals"] += 1
        coverage["finalized_interval_seconds"] += duration
        coverage["complete_intervals" if r["status"] == "complete" else "partial_intervals"] += 1
        f = r["financial"]
        c = f["comparison"]
        rate = (f.get("rate") or {}).get("gbp_per_kwh")
        coverage["common_energy_seconds"] += c["covered_seconds"]
        if not number(rate):
            coverage["missing_tariff_seconds"] += duration
            coverage["unpriced_intervals"] += 1
        else:
            actual = r["energy"]["grid_import"]
            if number(actual.get("kwh")) and actual["covered_seconds"] > 0:
                add_money("standalone_actual_import_gbp", dec(actual["kwh"]) * dec(rate))
                coverage["actual_expenditure_seconds"] += actual["covered_seconds"]
            if c["financial_covered_seconds"] and number(c.get("actual_import_kwh")) and number(c.get("no_battery_import_kwh")):
                a = dec(c["actual_import_kwh"]) * dec(rate)
                n = dec(c["no_battery_import_kwh"]) * dec(rate)
                add_money("actual_import_gbp", a)
                add_money("estimated_no_battery_gbp", n)
                add_money("savings_gbp", n-a)
                coverage["comparison_seconds"] += c["financial_covered_seconds"]
                for key in ("unchanged_estimate_seconds", "unchanged_nonzero_estimate_seconds", "nighttime_fit_estimate_seconds"):
                    coverage[key] += c.get(key, 0)
        for key, item in r["energy"].items():
            if isinstance(item, dict) and "covered_seconds" in item and number(item.get("kwh")):
                metrics[key]["covered_seconds"] += item["covered_seconds"]
                metrics[key]["kwh"] += dec(item["kwh"])
    coverage["missing_comparable_energy_seconds"] = coverage["finalized_interval_seconds"] - coverage["common_energy_seconds"]
    return coverage, money, metrics, versions


def validate_record(audit, r, started):
    at = r["start_at"]
    label = dt.datetime.fromtimestamp(at, LONDON).isoformat()
    def check(ok, text):
        audit.check(ok, f"{label}: {text}")
    check(at % SLOT == 0 and r["end_at"] == at + SLOT, "UTC slot boundaries")
    check(r["local_date"] == dt.datetime.fromtimestamp(at, LONDON).date().isoformat(), "London date")
    available = max(0, r["end_at"] - max(at, started))
    f = r["financial"]
    c = f["comparison"]
    rate = f.get("rate")
    price = (rate or {}).get("gbp_per_kwh")
    if rate:
        check(rate.get("vat_included") is True and str(rate.get("tariff", "")).startswith("E-1R-AGILE-"), "Agile VAT-inclusive rate")
        check(number(price) and equal(rate.get("p_per_kwh"), price*100), "GBP/kWh to p/kWh units")
    for key, item in r["energy"].items():
        if not isinstance(item, dict) or "covered_seconds" not in item:
            continue
        seconds = item["covered_seconds"]
        check(0 <= seconds <= available, f"{key} coverage range")
        check(equal(item.get("coverage_percent"), seconds / SLOT * 100), f"{key} coverage percentage")
        check((seconds == 0) == (item.get("kwh") is None), f"{key} absent vs measured zero")
        for counter in ("unchanged_estimate_seconds", "unchanged_nonzero_estimate_seconds", "nighttime_fit_estimate_seconds"):
            check(0 <= item.get(counter, 0) <= seconds, f"{key} {counter} subset")
        check(item.get("unchanged_nonzero_estimate_seconds", 0) <= item.get("unchanged_estimate_seconds", 0), f"{key} nonzero subset")
    for key in ("grid_import", "grid_export"):
        v = r["energy"][key].get("kwh")
        check(v is None or number(v) and v >= 0, f"{key} nonnegative")
    common = c["covered_seconds"]
    priced = c["financial_covered_seconds"]
    check(0 <= priced <= common <= available, "matched coverage bounds")
    check(priced == (common if number(price) else 0), "tariff coverage")
    check(equal(f["comparison_coverage_percent"], priced / SLOT * 100), "comparison coverage percentage")
    for key in ("unchanged_estimate_seconds", "unchanged_nonzero_estimate_seconds", "nighttime_fit_estimate_seconds"):
        check(0 <= c.get(key, 0) <= common, f"comparison {key} subset")
    check(c.get("unchanged_nonzero_estimate_seconds", 0) <= c.get("unchanged_estimate_seconds", 0), "matched nonzero estimate subset")
    a, n = c.get("actual_import_kwh"), c.get("no_battery_import_kwh")
    check((common == 0 and a is None and n is None) or (common > 0 and number(a) and number(n) and a >= 0 and n >= 0), "matched energy present and nonnegative")
    delta = (n-a)*price if number(a) and number(n) and number(price) else None
    check(equal(c.get("recorded_cash_difference_gbp"), delta), "independent matched difference")
    check(equal(c.get("cash_difference_gbp"), delta if common == SLOT else None), "complete difference only on full coverage")
    check(f.get("comparison_complete") == (common == SLOT and number(price)), "comparison completeness")
    for energy, recorded, full in ((r["energy"]["grid_import"], "recorded_actual_import_gbp", "actual_import_gbp"),
                                    (f["no_battery_import"], "recorded_no_battery_import_gbp", "no_battery_import_gbp")):
        kwh = energy.get("kwh")
        cost = kwh*price if number(kwh) and number(price) else None
        check(equal(f.get(recorded), cost), f"{recorded} multiplication")
        check(equal(f.get(full), cost if energy["covered_seconds"] == SLOT else None), f"{full} full coverage")
    # No assumed export or standing charge income enters these formulas.


def validate_report(audit, report, rows, started, from_at, to_at):
    coverage, money, metrics, versions = aggregate(rows, started, from_at, to_at)
    published = report["coverage"]
    for key in ("finalized_intervals", "finalized_interval_seconds", "complete_intervals", "partial_intervals",
                "common_energy_seconds", "missing_comparable_energy_seconds", "actual_expenditure_seconds",
                "comparison_seconds", "missing_tariff_seconds", "unpriced_intervals", "unchanged_estimate_seconds",
                "unchanged_nonzero_estimate_seconds", "nighttime_fit_estimate_seconds"):
        audit.check(published.get(key, 0) == coverage[key], f"report {key} reconciliation")
    eligible = published["eligible_elapsed_seconds"]
    audit.check(eligible == max(0, report["elapsed_end_at"] - max(from_at, started)), "report elapsed eligible denominator")
    audit.check(published["before_collection_seconds"] + eligible == published["calendar_elapsed_seconds"], "before collection + eligible time")
    audit.check(published["finalized_interval_seconds"] + published["pending_or_missing_completed_seconds"] + published["current_partial_seconds"] == eligible, "coverage duration partitions")
    percent = coverage["comparison_seconds"]/eligible*100 if eligible else None
    audit.check(equal(published["comparison_percent"], percent), "report coverage ratio")
    for key in ("actual_import_gbp", "estimated_no_battery_gbp", "savings_gbp", "standalone_actual_import_gbp"):
        audit.check(equal(report["financial"].get(key), float(money[key]) if money[key] is not None else None), f"report {key} independent reconciliation")
    reduction = money["savings_gbp"]/money["estimated_no_battery_gbp"]*100 if money["estimated_no_battery_gbp"] is not None and money["estimated_no_battery_gbp"] > 0 else None
    audit.check(equal(report["financial"].get("percentage_reduction"), float(reduction) if reduction is not None else None), "report percentage from totals")
    audit.check(set(report["methodology_versions"]) == versions, "methodology versions disclosed")
    for key in ("standing_charges_gbp", "export_revenue_gbp", "fit_payments_gbp"):
        audit.check(report["financial"].get(key) is None, f"{key} excluded/unavailable")
    for key, value in report["energy"].items():
        expected = metrics.get(key, {})
        audit.check(value["covered_seconds"] == expected.get("covered_seconds", 0), f"report {key} energy coverage")
        audit.check(equal(value["kwh"], float(expected["kwh"]) if "kwh" in expected else None), f"report {key} subtotal")
    print(f"  {coverage['finalized_intervals']} finalized slots; comparable {coverage['comparison_seconds']} / {eligible} s; versions {sorted(versions)}")


def baseline(audit, dbpath):
    path = pathlib.Path(dbpath)
    def command(*args):
        try:
            return subprocess.run(args, capture_output=True, text=True, timeout=3, check=True).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return "unavailable"
    for name in (path, pathlib.Path(str(path)+"-wal")):
        print(f"  {name.name}: {name.stat().st_size / 1048576:.2f} MiB" if name.exists() else f"  {name.name}: missing")
    print(f"  Disk available: {shutil.disk_usage(path.parent).free / 2**30:.2f} GiB")
    # Count on a read-only connection, bounded even if the table has grown.
    with sqlite3.connect("file:" + urllib.parse.quote(str(path), safe="/") + "?mode=ro", uri=True, timeout=2) as db:
        for label, query in (("accounting count", "SELECT count(*) FROM accounting_intervals"),
                             ("raw sample count", "SELECT count(*) FROM samples"),
                             ("schema version", "PRAGMA user_version")):
            deadline = time.monotonic() + 3
            db.set_progress_handler(lambda: int(time.monotonic() > deadline), 10000)
            try:
                print(f"  {label}: {db.execute(query).fetchone()[0]}")
            except sqlite3.Error as exc:
                audit.warn(f"{label} unavailable within bound: {exc}")
            finally:
                db.set_progress_handler(None, 0)
    pid = command("systemctl", "show", "hems-core", "-p", "MainPID", "--value")
    print("  HEMS process:", command("ps", "-p", pid, "-o", "pid,rss,pcpu,etime"))
    print("  Service:", command("systemctl", "show", "hems-core", "-p", "ActiveState", "-p", "NRestarts", "-p", "ExecMainStartTimestamp"))
    print("  System load:", os.getloadavg())
    print("  Memory:", command("free", "-m"))
    print("  Temperature:", command("vcgencmd", "measure_temp"))
    print("  Throttling:", command("vcgencmd", "get_throttled"))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--base-url", default="http://127.0.0.1:3001")
    p.add_argument("--days", type=int, choices=range(1, 8), default=2)
    p.add_argument("--timeout", type=int, choices=range(2, 16), default=6)
    p.add_argument("--baseline", action="store_true")
    p.add_argument("--db", default="/var/lib/hems-core/history.sqlite3")
    args = p.parse_args()
    audit = Audit()
    deadline = time.monotonic()+60
    def get(path):
        remain = deadline-time.monotonic()
        if remain <= 0:
            raise TimeoutError("60-second API validation budget expired")
        t = time.monotonic()
        with urllib.request.urlopen(args.base_url.rstrip("/") + path, timeout=min(args.timeout, remain)) as response:
            result = json.load(response)
        print(f"  {path.split('?')[0]} {time.monotonic()-t:.3f}s")
        return result
    try:
        print("HEMS accounting validation", dt.datetime.now(LONDON).isoformat())
        status = get("/api/accounting")
        started = int(dt.datetime.fromisoformat(status["recording_started_at"].replace("Z","+00:00")).timestamp())
        today = dt.datetime.now(LONDON).date()
        start, _ = day_bounds(today-dt.timedelta(days=args.days-1))
        _, end = day_bounds(today)
        raw = get(f"/api/accounting/intervals?from={start}&to={end}&limit=400")
        audit.check(not raw["truncated"], "bounded interval response not truncated")
        rows=raw["rows"]
        starts=[r["start_at"] for r in rows]
        audit.check(starts == sorted(set(starts)), "ordered unique interval keys")
        finalized=[r for r in rows if r["finalized"]]
        prior_failures=audit.failures
        for r in finalized:
            validate_record(audit,r,started)
        if audit.failures==prior_failures and finalized:
            print(f"PASS {len(finalized)} finalized interval financial and coverage invariants")
        for offset in range(args.days):
            a,b=day_bounds(today-dt.timedelta(days=offset))
            report=get(f"/api/accounting/report?period=today&offset={offset}")
            local=[r for r in finalized if a <= r["start_at"] < b]
            last=local[-1]["start_at"] if local else None
            if report["calendar_start_at"] != a or report["last_finalized_interval_at"] != last:
                audit.warn("report snapshot changed during collection; retry after finalization")
                continue
            prior_failures=audit.failures
            validate_report(audit,report,local,started,a,b)
            if audit.failures==prior_failures:
                print(f"PASS daily report offset={offset} reconciles with finalized intervals")
        now=int(time.time())
        next_at=status["next_finalize_at"]
        if now >= next_at + SLOT + 600:
            audit.warn("finalization cursor is behind the normal ten-minute grace; check recovery")
        if status.get("current") is None:
            audit.warn("no current interval yet")
        elif now-status["current"]["calculated_at"] > 300:
            audit.warn("current accounting snapshot more than five minutes old")
        # Explicitly separate coverage by actual stored methodology.
        for version in sorted({r["methodology_version"] for r in finalized}):
            subset=[r for r in finalized if r["methodology_version"]==version]
            coverage,_,metrics,_=aggregate(subset,started,start,end)
            seconds=coverage["finalized_interval_seconds"]
            if not seconds: continue
            print(f"  Version {version}: {len(subset)} slots, {seconds}s finalized")
            missing=(coverage["missing_tariff_seconds"])
            for key,target in TARGETS.items():
                pct=metrics.get(key,{}).get("covered_seconds",0)/seconds*100
                print(f"    {key}: {pct:.2f}% (target {target:.1f}%)")
                if pct < target: audit.warn(f"v{version} {key} below monitoring target")
            pct=coverage["comparison_seconds"]/seconds*100
            print(f"    matched: {pct:.2f}%; tariff: {(seconds-missing)/seconds*100:.2f}%")
            if pct<98: audit.warn(f"v{version} matched coverage below 98%")
            if missing: audit.warn(f"v{version} missing tariff coverage")
        if not finalized: audit.warn("no finalized records in validation window")
        if args.baseline:
            baseline(audit,args.db)
    except (OSError, ValueError, TypeError, KeyError, sqlite3.Error, TimeoutError) as exc:
        audit.check(False, f"validation could not complete: {type(exc).__name__}: {exc}")
    print(f"{'FAIL' if audit.failures else 'WARN' if audit.warnings else 'PASS'}: {audit.failures} invariant failures, {audit.warnings} warnings")
    return int(audit.failures != 0)


if __name__ == "__main__":
    sys.exit(main())
