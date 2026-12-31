#!/usr/bin/env python3
"""A made-up source for stream-bench: one JSON line at a time with a chart's points or a table's rows.

    python3 -I source.py chart | table | full-chart | full-table

`chart` has 2 series and `table` 100 rows, once a second. The full ones come twice a second and are as
large as the daemon takes, 64,512 bytes of records.
"""
import datetime
import json
import sys
import time

FULL = 64_000


def points(step, series):
    at = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    return [{"series": "core %d" % n, "x": at, "y": (step * (n + 3)) % 100, "unit": "%"} for n in range(series)]


def rows(step, count, note):
    return [
        {"key": "p%d" % n, "cells": {"name": "program %d" % n, "cpu": (step * (n + 7)) % 100, "memory": 80 + n * 9, "note": note}}
        for n in range(count)
    ]


def filled(make):
    """As many records as fit."""
    count = 1000
    while len(json.dumps(make(count), separators=(",", ":"))) > FULL:
        count -= 10
    return count


def main():
    kind = sys.argv[1]
    make = {
        "chart": lambda step: points(step, 2),
        "table": lambda step: rows(step, 100, ""),
        "full-chart": lambda step: points(step, most),
        "full-table": lambda step: rows(step, most, "x" * 40),
    }[kind]
    most = filled((lambda n: points(99, n)) if kind == "full-chart" else (lambda n: rows(99, n, "x" * 40)))
    step, due = 0, time.monotonic()
    while True:
        print(json.dumps(make(step), separators=(",", ":")), flush=True)
        step += 1
        due += 0.5 if kind.startswith("full") else 1
        time.sleep(max(0, due - time.monotonic()))


if __name__ == "__main__":
    try:
        main()
    except (BrokenPipeError, KeyboardInterrupt):
        pass
