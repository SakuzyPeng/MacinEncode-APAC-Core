"""Render Apple benchmark JSONL as offline, anonymized rate-distortion curves."""

import argparse
from collections import defaultdict
import json
import math
from pathlib import Path

from corpus import check, private_report, run_cli

LAYOUT = {2: "立体声", 6: "5.1", 12: "7.1.4", 16: "9.1.6", 24: "22.2"}
KIND = {"synthetic": "合成信号", "pcm": "PCM / 无损", "apac": "APAC 解码参考"}
LINES = {"apple": ("Apple", "#126ca5"), "test": ("MacinEncode", "#b24618")}


def collect(paths):
    identity = None
    groups = defaultdict(dict)
    for path in paths:
        header, *rows, footer = map(json.loads, path.read_bytes().splitlines())
        check(
            footer.get("complete")
            and rows
            and len(rows) == footer["cases"]
            and sum("error" in r for r in rows) == footer["failed"],
            "incomplete benchmark",
        )
        settings = [header[k] for k in ["builds", "strategy", "preroll", "system_build", "grid"]]
        if identity is None:
            identity = settings
        check(settings == identity, "cannot combine different encoders or settings")
        for row in rows:
            key = (row["kind"], row["rate"], row["channels"], row["id"])
            req = row["requested_bps"]
            check(
                key[0] in KIND
                and key[1] in (44100, 48000)
                and key[2] in LAYOUT
                and type(req) is int
                and req not in groups[key],
                "duplicate or unknown trial",
            )
            groups[key][req] = row
    return groups


def values(r, key):
    data = r[key]
    x = data["actual_bps"] / 1000
    y = data["full_range"]["core_snr_db"]
    check(
        x > 0 and math.isfinite(x) and y is not None and math.isfinite(y),
        "invalid curve coordinate",
    )
    return x, y


def panel(group, trials, number):
    kind, rate, n, _ = group
    data = [trials[t] for t in sorted(trials)]
    out = [f"<section><h2>{number:02d}　{LAYOUT[n]} · {rate / 1000:g} kHz</h2><p>{KIND[kind]}</p>"]
    valid = [r for r in data if "error" not in r and r["matched"]]
    if valid:
        xy = [values(r, k) for r in valid for k in LINES]
        xmin, xmax = min(x for x, _ in xy), max(x for x, _ in xy)
        ymin, ymax = math.floor(min(y for _, y in xy)) - 1, math.ceil(max(y for _, y in xy)) + 1
        if xmax == xmin:
            xmin, xmax = xmin - 1, xmax + 1

        def pixel(x, y):
            return 51 + 452 * (x - xmin) / (xmax - xmin), 219 - 190 * (y - ymin) / (ymax - ymin)

        out.append(
            '<svg role="img" aria-label="核心频带信噪比随载荷码率变化" viewBox="0 0 554 260">'
        )
        for tick in range(5):
            x, y = (xmin + (xmax - xmin) * tick / 4, ymin + (ymax - ymin) * tick / 4)
            px, py = pixel(x, y)
            out.append(
                f'<path stroke="#d7e0e4" d="M51 {py}H503"/><text x="42" y="{py + 4}" text-anchor="end">{y:.1f}</text>'
                f'<text x="{px}" y="243" text-anchor="middle">{x:.0f}</text>'
            )
        for key, (name, color) in LINES.items():
            coords = [pixel(x, y) for x, y in sorted(values(r, key) for r in valid)]
            pts = " ".join(f"{x:.2f},{y:.2f}" for x, y in coords)
            out.append(
                f'<polyline stroke="{color}" fill="none" stroke-width="2.5" points="{pts}"/>'
            )
            for x, y in coords:
                out.append(f'<circle cx="{x}" cy="{y}" r="4" fill="{color}"/>')
        out.append("</svg>")
    out.append(
        "<table><thead><tr><th>标称 kbps</th><th>Apple<br>kbps / dB</th><th>MacinEncode<br>kbps / dB</th><th>差值 dB</th></tr></thead><tbody>"
    )
    for r in data:
        out.append(f"<tr><td>{r['requested_bps'] / 1000:g}</td>")
        if "error" in r:
            out.append('<td colspan="3">测量失败，未纳入曲线</td></tr>')
            continue
        a, b = [values(r, k) for k in LINES]
        delta = f"{b[1] - a[1]:+.2f}" if r["matched"] else "未配对"
        out.append(
            f"<td>{a[0]:.2f} / {a[1]:.2f}</td><td>{b[0]:.2f} / {b[1]:.2f}</td><td>{delta}</td></tr>"
        )
    return "".join(out) + "</tbody></table></section>"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("reports", type=Path, nargs="+")
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    groups = collect(args.reports)
    with private_report(args.out) as f:
        f.write("""<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>APAC 同码率对照</title>
<style>
body{margin:3vw auto;padding:0 3vw;max-width:1150px;color:#162831;background:#f2f6f7;font:16px/1.55 system-ui,sans-serif}
p{max-width:54em}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,455px),1fr));gap:20px}
section{padding:20px;background:white;border:1px solid #c9d7dc;border-radius:12px}
h2{margin:0;font-size:20px}svg{max-width:100%;font-size:13px;fill:#526571}
table{width:100%;font-size:14px;border-collapse:collapse;font-variant-numeric:tabular-nums}
th,td{text-align:right;padding:6px 2px;border-bottom:1px solid #d7e0e4}th:first-child,td:first-child{text-align:left}
</style><h1>APAC 同码率对照</h1>
<p>横轴为实际载荷码率（kbps），纵轴为非 LFE 声道在 125 Hz 至 12.5 kHz 的合计信噪比（dB）。同一组的原音和时长相同。差值为 MacinEncode 减去 Apple。标称值仅用于向 Apple 请求编码。</p>
<p><b style="color:#126ca5">● Apple</b>　　 <b style="color:#b24618">● MacinEncode</b>　　 连线仅供辨识实测点。数值不代表盲听偏好。</p><main>""")
        for i, (group, trials) in enumerate(sorted(groups.items()), 1):
            f.write(panel(group, trials, i))
        f.write("</main></html>")


if __name__ == "__main__":
    run_cli(main)
