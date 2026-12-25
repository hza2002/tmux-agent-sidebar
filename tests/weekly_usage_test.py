import json
import sys
import tempfile
import unittest
from unittest.mock import patch
from dataclasses import replace
from itertools import product
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from weekly_usage import Event, archive_quota, confidence, estimate, local_events, merge, report, snapshot


def event(i):
    return Event(str(i), "one", i, "gpt-6.3-astra", "default", 10, 10000, i, "pro")


def rollout_line(**limits):
    item = {"type": "event_msg", "timestamp": "1970-01-01T00:00:01Z",
            "payload": {"type": "token_count", "rate_limits": limits}}
    return json.dumps(item).encode() + b"\n"


class WeeklyUsageTest(unittest.TestCase):
    def test_property_weekly_slot_selection(self):
        valid = {"window_minutes": 10080, "used_percent": 0, "resets_at": 2}
        slots = [
            (valid, (2, 0, None)),
            (dict(valid, used_percent=12.5), (2, 12.5, None)),
            (dict(valid, used_percent=100, resets_at=604861), (604861, 100, None)),
            (None, None), ("invalid", None), ({"window_minutes": 10080}, None),
            (dict(valid, window_minutes=300), None),
            (dict(valid, used_percent=True), None), (dict(valid, used_percent="0"), None),
            (dict(valid, used_percent=-0.1), None), (dict(valid, used_percent=100.1), None),
            (dict(valid, resets_at=1), None), (dict(valid, resets_at=604862), None),
            (dict(valid, resets_at=2.5), None),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "rollout.jsonl"
            for (a, first), (b, second) in product(slots, repeat=2):
                path.write_bytes(rollout_line(primary=a, secondary=b))
                with self.subTest(primary=a, secondary=b):
                    self.assertEqual(snapshot(dict(path=path, offset=0, ts=1)), first or second)

    def test_property_archive_ignores_malformed_plans(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "rollout.jsonl"
            archive = path.with_suffix(".sqlite3")
            rows = []
            plans = ["pro", None, False, 1, ["private"], {"private": 1}]
            with path.open("wb") as source:
                for i, plan in enumerate(plans):
                    row = dict(key=str(i), path=str(path), offset=source.tell(), ts=1,
                               account="one", model="m", tier="default", usd=1)
                    rows.append(json.dumps(row))
                    window = {"window_minutes": 10080, "resets_at": 10000, "used_percent": i}
                    source.write(rollout_line(plan_type=plan, primary=window))
            with patch("weekly_usage.subprocess.check_output", return_value="\n".join(rows).encode()):
                events = list(local_events(0, archive))
                self.assertEqual([e.plan for e in events], ["pro"] + [None] * (len(plans) - 1))
                self.assertEqual(archive_quota(events, archive), len(plans))
                path.unlink()
                self.assertEqual(list(local_events(0, archive)), events)

    def test_property_change_alert_includes_exact_twenty_percent(self):
        # 19.99 and 20.01 both display as 20.0, but only the latter triggers an alert.
        for price, direction, step in product([1, 1.2, 0.01], [-1, 1], [19.99, 20, 20.01]):
            before = [replace(event(i), usd=price) for i in range(27)]
            after = [replace(e, key="next-" + e.key, ts=e.ts + 500, reset=20000,
                             usd=price * (100 + direction * step) / 100) for e in before]
            with self.subTest(price=price, direction=direction, step=step):
                _, row = report(before + after, now=600)
                expected = f"{direction * step:+.1f}" + ("!" if step >= 20 else "")
                self.assertEqual(row["change%"], expected)

    def test_only_matching_weekly_snapshot(self):
        limits = {"primary": {"window_minutes": 300},
                  "secondary": {"window_minutes": 10080, "used_percent": 32, "resets_at": 604800}}
        item = {"timestamp": "1970-01-01T00:00:01Z",
                "payload": {"type": "token_count", "rate_limits": limits}}
        with tempfile.NamedTemporaryFile() as f:
            f.write(b"skip\n" + json.dumps(item).encode())
            f.flush()
            row = {"path": f.name, "offset": 5, "ts": 1}
            self.assertEqual(snapshot(row), (604800, 32, None))
            self.assertIsNone(snapshot(dict(row, ts=2)))
            self.assertIsNone(snapshot(dict(row, offset=0)))
        self.assertIsNone(snapshot(row))

    def test_partial_cycle_stale_reading_and_jump(self):
        events = [event(i) for i in range(40, 60)]
        events[3] = replace(events[3], percent=42)
        events.insert(4, replace(event(43), key="extra", usd=0))
        events.append(event(75))
        row, = report(events)
        self.assertEqual(row["jump_pp"], "16")
        self.assertEqual(row["est100_USD"], "1000")
        self.assertEqual(row["astra63_USD"], "1000")
        self.assertEqual(row["blocks"], 3)

    def test_separate_accounts_and_resets(self):
        rows = list(report([event(0), replace(event(1), reset=10002),
                            replace(event(2), account="two"), replace(event(3), reset=30000),
                            replace(event(4), account=""), replace(event(5), reset=None)]))
        self.assertEqual([r["seen_USD"] for r in rows], ["20.00", "10.00", "10.00"])
        self.assertEqual(rows[0]["est100_USD"], "-")

    def test_merge_repeated_and_conflicting_keys(self):
        events, conflicts = merge([event(1), event(1), event(2), replace(event(2), account="two"),
                                   event(3), replace(event(3), reset=None, percent=None)])
        self.assertEqual(list(events), [event(1), event(3)])
        self.assertEqual(conflicts, 1)

    def test_archive_keeps_quota_and_reprojects_account(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "archive/quota.sqlite3"
            row = dict(key="k", ts=12, account="a", model="m", tier="default", usd=1)
            with patch("weekly_usage.subprocess.check_output", return_value=json.dumps(row).encode()), \
                    patch("weekly_usage.snapshot", return_value=(5000, 50, "pro")):
                events = list(local_events(0, path))
            self.assertEqual(archive_quota(events, path), 1)
            self.assertEqual(archive_quota(events, path), 0)
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            row.update(account="b", usd=2)
            with patch("weekly_usage.subprocess.check_output", return_value=json.dumps(row).encode()), \
                    patch("weekly_usage.snapshot", side_effect=AssertionError):
                current, = local_events(0, path)
            self.assertNotEqual(current.account, events[0].account)
            self.assertEqual((current.usd, current.percent), (2, 50))

    def test_remaining_only_for_latest_unexpired_cycle(self):
        first = [event(i) for i in range(52)]
        second = [replace(event(i), ts=500+i, reset=20000, usd=13) for i in range(27)]
        old, new = report(first + second, now=600)
        self.assertEqual((old["confidence"], old["left_USD"]), ("high", "-"))
        self.assertEqual((new["confidence"], new["left_USD"]), ("medium", "962.00"))
        self.assertEqual(new["change%"], "+30.0!")
        self.assertEqual(list(report(second, now=20000))[0]["left_USD"], "-")
        for override in (dict(account="two"), dict(plan="plus"), dict(tier="priority")):
            other = [replace(e, **override) for e in second]
            self.assertEqual(list(report(first + other))[-1]["change%"], "-")

    def test_quality_penalties(self):
        self.assertEqual(confidence([100] * 10, 5, 0), "low")
        self.assertEqual(confidence([100] * 10, 0, 1), "low")
        self.assertEqual(confidence([60, 140] * 5, 0, 0), "low")

    def test_mixed_and_unpriced_blocks(self):
        events = [event(i) for i in range(17)]
        events[2] = replace(events[2], tier="priority")
        events[7] = replace(events[7], usd=None)
        samples, astra, _ = estimate(events)
        self.assertEqual(samples, [1000, 1000])
        self.assertEqual(astra, [1000])


if __name__ == "__main__":
    unittest.main()
