"""Validate a completed blind ballot before identifying any candidate trials."""

import argparse
import csv
import json
from pathlib import Path

from corpus import check, private_report, run_cli
from package_listening import HEADER, LAYOUTS


def assess(key, ballot):
    device = ballot["device"].strip()
    check(device, "missing listening setup")
    entries = key["keys"]
    check({r["channels"] for r in entries} == {2, 6, 12}, "missing listening layout")
    answers = {r["token"]: r for r in ballot["answers"]}
    check(
        len(entries) == len(answers) == len(ballot["answers"])
        and set(answers) == {r["token"] for r in entries},
        "missing, duplicate or foreign answers",
    )
    review, worse = [], []
    for row in entries:
        answer = answers[row["token"]]
        check(all(answer[k] == row[k] for k in ("trial", "channels", "bps")), "wrong ballot")
        verdict = answer["rating"]
        check(
            verdict in ("未听出明显退化", "A 明显较差", "B 明显较差", "两者都有问题", "无法判断"),
            "unknown verdict",
        )
        if verdict in ("两者都有问题", "无法判断"):
            review.append(row["trial"])
        elif verdict.startswith(row["candidate"] + " "):
            worse.append(row["trial"])
    return dict(
        device=device,
        trials=len(entries),
        candidate_flagged=worse,
        review=review,
        passed=not worse and not review,
    )


def read_ballot(path, device=None):
    if path.suffix.lower() != ".csv":
        return json.loads(path.read_bytes())
    check(device and device.strip(), "specify --device for a CSV ballot")
    channels = {label: n for n, label in LAYOUTS.items()}
    answers = []
    with path.open(encoding="utf-8-sig", newline="") as src:
        rows = csv.reader(src)
        check(next(rows, None) == HEADER, "invalid scores header")
        for row in rows:
            trial, layout, kbps, rating, note, token = row
            check(token.startswith("t-") and layout in channels, "invalid scores row")
            answers.append(
                dict(
                    trial=int(trial),
                    channels=channels[layout],
                    bps=int(kbps) * 1000,
                    rating=rating.strip(),
                    note=note,
                    token=token[2:],
                )
            )
    return dict(device=device, answers=answers)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for field in ("key", "ballot", "out"):
        p.add_argument("--" + field, type=Path, required=True)
    p.add_argument("--device", help="listening setup, required for scores.csv")
    args = p.parse_args()
    result = assess(json.loads(args.key.read_bytes()), read_ballot(args.ballot, args.device))
    with private_report(args.out) as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    print(result["trials"], "trials, passed", result["passed"])
    return int(not result["passed"])


if __name__ == "__main__":
    run_cli(main)
