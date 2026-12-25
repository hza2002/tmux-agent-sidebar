#!/usr/bin/env python3
"""Report observed Codex weekly quotas and API-equivalent USD by account."""
import argparse
import csv
import hashlib
import json
import math
import os
import sqlite3
import statistics
import subprocess
import sys
import time
from collections import defaultdict
from contextlib import closing
from dataclasses import asdict, dataclass, replace
from datetime import datetime
from pathlib import Path

BINARY = Path(__file__).resolve().parents[1] / "target/release/tmux-agent-sidebar"
WEEK = 604800
DATA = Path(os.environ.get("XDG_DATA_HOME", ""))
if not DATA.is_absolute():
    DATA = Path.home() / ".local/share"
ARCHIVE = DATA / "tmux-agent-sidebar/weekly-reports/quota.sqlite3"


@dataclass(frozen=True)
class Event:
    key: str
    account: str
    ts: int
    model: str
    tier: str | None
    usd: float | None
    reset: int | None
    percent: float | None
    plan: str | None


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()[:32]


def snapshot(row):
    try:
        with open(row["path"], "rb") as source:
            source.seek(row["offset"])
            item = json.loads(source.readline(2**20))
        payload = item["payload"]
        ts = datetime.fromisoformat(item["timestamp"].replace("Z", "+00:00"))
        if int(ts.timestamp()) != row["ts"] or payload["type"] != "token_count":
            return None
        limits = payload.get("rate_limits") or {}
        if limits.get("limit_id") not in (None, "codex"):
            return None
        plan = limits.get("plan_type")
        for slot in ("primary", "secondary"):
            w = limits.get(slot)
            if not isinstance(w, dict) or w.get("window_minutes") != 10080:
                continue
            reset, pct = w.get("resets_at"), w.get("used_percent")
            # JSON booleans are not quota measurements, even though bool subclasses int.
            if type(reset) is not int or type(pct) not in (int, float):
                continue
            if row["ts"] < reset <= row["ts"] + WEEK + 60 and 0 <= pct <= 100:
                return reset, pct, plan if isinstance(plan, str) else None
    except (OSError, ValueError, TypeError, KeyError, AttributeError):
        return None


def local_events(start, archive=ARCHIVE):
    saved = {}
    if archive.exists():
        with closing(sqlite3.connect(archive.as_uri() + "?mode=ro", uri=True)) as db:
            for key, ts, reset, pct, plan in db.execute(
                "SELECT key, ts, reset, pct, plan FROM quota WHERE ts >= ?", (start,)
            ):
                saved[key, ts] = reset, pct, plan
    data = subprocess.check_output([BINARY, "usage-history", "weekly-data", str(start)])
    for line in data.splitlines():
        if not line:
            continue
        r = json.loads(line)
        key = digest(r["key"])
        quota = saved.get((key, r["ts"])) or snapshot(r)
        yield Event(key, digest(r["account"]) if r["account"] else "",
                    r["ts"], r["model"], r["tier"], r["usd"],
                    *(quota or (None, None, None)))


def archive_quota(events, path=ARCHIVE):
    # Only preserve fields absent from the ledger. Re-project accounts on every read.
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.touch(mode=0o600, exist_ok=True)
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("""CREATE TABLE IF NOT EXISTS quota (
            key TEXT, ts INTEGER, reset INTEGER, pct REAL, plan TEXT,
            PRIMARY KEY(key, ts)) WITHOUT ROWID""")
        db.executemany("INSERT OR IGNORE INTO quota VALUES (?, ?, ?, ?, ?)", (
            (e.key, e.ts, e.reset, e.percent, e.plan) for e in events if e.reset
        ))
        return db.total_changes


def merge(events):
    unique, conflicts = {}, set()
    for e in events:
        old = unique.get(e.key)
        if old and old != e:
            same_usage = (old.ts, old.model, old.tier, old.usd) == (e.ts, e.model, e.tier, e.usd)
            same_quota = (old.reset, old.percent, old.plan) == (e.reset, e.percent, e.plan)
            if (not same_usage
                    or (old.account and e.account and old.account != e.account)
                    or (old.reset and e.reset and not same_quota)):
                conflicts.add(e.key)
            else:
                e = replace(e if e.reset else old, account=e.account or old.account)
        unique[e.key] = e
    for key in conflicts:
        del unique[key]
    return unique.values(), len(conflicts)


def cycles(events):
    groups = defaultdict(list)
    for e in events:
        if e.account and e.reset:
            groups[e.account].append(e)
    for account, group in groups.items():
        batch = []
        for e in sorted(group, key=lambda e: e.reset):
            if batch and e.reset - batch[0].reset > 300:
                yield account, batch
                batch = []
            batch.append(e)
        yield account, batch


def estimate(events):
    # Use complete five-point blocks between observed transitions. Do not
    # charge the first partial percentage or bridge a discontinuity.
    samples, astra = [], []
    pure = True
    last = start = None
    cost = jump = 0
    for e in sorted(events, key=lambda e: (e.ts, e.percent)):
        # Concurrent completions can arrive with stale provider snapshots.
        pct = max(last or 0, e.percent)
        if last is not None and pct > last + 1:
            jump += pct - last
            start = None
        elif last is not None and pct > last:
            if start is None or pct - start >= 5:
                if start is not None:
                    samples.append(cost * 100 / (pct - start))
                    if pure:
                        astra.append(samples[-1])
                start, cost, pure = pct, 0, True
        last = pct
        pure &= e.model == "gpt-6.3-astra" and e.tier in ("default", "standard")
        cost += e.usd or 0
        if e.usd is None:
            start = None
    return samples, astra, jump


def confidence(samples, jump, unpriced):
    median = statistics.median(samples)
    mad = statistics.median(abs(value - median) for value in samples)
    if not median or unpriced or jump >= 5 or mad > median * 0.20:
        return "low"
    if len(samples) >= 10 and not jump and mad <= median * 0.10:
        return "high"
    return "medium" if len(samples) >= 5 else "low"


def report(events, now=None):
    now = time.time() if now is None else now
    previous = {}
    # A newer observed cycle supersedes an earlier advertised reset.
    groups = sorted(cycles(events), key=lambda pair: max(e.ts for e in pair[1]))
    latest = dict(groups)
    for account, group in groups:
        pcts = [e.percent for e in group]
        samples, astra, jump = estimate(group)
        plans = sorted({e.plan for e in group if e.plan})
        reset = statistics.median(e.reset for e in group)
        models = sorted({e.model.removeprefix("gpt-") + ("" if e.tier in ("default", "standard")
                         else "/" + (e.tier or "?")) for e in group})
        unpriced = sum(e.usd is None for e in group)
        value = statistics.median(samples) if len(samples) >= 3 and len(plans) <= 1 else None
        quality = confidence(samples, jump, unpriced) if value is not None else "-"
        remaining = change = "-"
        if value is not None and latest[account] is group and reset > now:
            remaining = f"{value * (100 - max(pcts)) / 100:.2f}"
        if quality in ("medium", "high") and len(plans) == len(models) == 1 and "?" not in models[0]:
            key = account, plans[0], models[0]
            if key in previous:
                delta = 100 * (value / previous[key] - 1)
                change = "0.0" if abs(delta) < 0.05 else f"{delta:+.1f}"
                # Both 0.8 and 1.2 can yield a change just below 20% in binary.
                if abs(delta) >= 20 or math.isclose(abs(delta), 20, rel_tol=1e-12):
                    change += "!"
            previous[key] = value
        yield {
            "account": account[:8],
            "plan": "+".join(plans) or "?",
            "reset_local": datetime.fromtimestamp(reset).strftime("%Y-%m-%d %H:%M"),
            "used%": f"{min(pcts):g}-{max(pcts):g}",
            "jump_pp": f"{jump:g}",
            "seen_USD": f"{sum(e.usd or 0 for e in group):.2f}",
            "unpriced": unpriced,
            "blocks": len(samples),
            "est100_USD": f"{value:.0f}" if value is not None else "-",
            "confidence": quality,
            "left_USD": remaining,
            "change%": change,
            "astra63_USD": f"{statistics.median(astra):.0f}" if len(astra) >= 3 and len(plans) <= 1 else "-",
            "models": "+".join(models),
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--days", type=int, default=35, help="local lookup days (default 35)")
    parser.add_argument("--save", type=Path, help="write new private JSONL snapshot")
    parser.add_argument("--merge", type=Path, action="append", default=[], help="include snapshot (repeatable)")
    parser.add_argument("--offline", action="store_true", help="only use --merge files")
    parser.add_argument("--archive", action="store_true", help="archive local weekly readings and exit")
    parser.add_argument("--csv", action="store_true")
    parser.add_argument("--account", help="filter report and saved snapshot by account tag")
    args = parser.parse_args()
    if args.days <= 0 or (args.offline and not args.merge):
        parser.error("use positive days and supply --merge with --offline")
    if args.archive and (args.merge or args.save or args.account or args.csv):
        parser.error("--archive only accepts --days")
    start = max(0, int(time.time()) - args.days * 86400)
    events = [] if args.offline else list(local_events(start))
    if args.archive:
        print(f"Archived {archive_quota(events)} new weekly readings in {ARCHIVE}")
        return
    for path in args.merge:
        with path.open() as source:
            events.extend(Event(**json.loads(line)) for line in source)
    events, conflicts = merge(events)
    if args.account:
        events = [e for e in events if e.account[:8] == args.account]
    if args.save:
        with os.fdopen(os.open(args.save, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as output:
            for e in events:
                print(json.dumps(asdict(e), separators=(",", ":")), file=output)
    missing = [e for e in events if not e.account or not e.reset]
    print(f"Excluded: {len(missing)} events (${sum(e.usd or 0 for e in missing):.2f} priced), "
          f"{sum(not e.account for e in missing)} missing account, "
          f"{sum(not e.reset for e in missing)} missing weekly snapshot, "
          f"{conflicts} conflicting keys.", file=sys.stderr)
    rows = list(report(events))
    if not rows:
        print("No matching weekly observations.", file=sys.stderr)
    elif args.csv:
        writer = csv.DictWriter(sys.stdout, fieldnames=rows[0])
        writer.writeheader()
        writer.writerows(rows)
    else:
        table = [list(rows[0])] + [list(map(str, row.values())) for row in rows]
        widths = [max(map(len, col)) for col in zip(*table)]
        for row in table:
            print("  ".join(v.ljust(w) for v, w in zip(row, widths)).rstrip())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
