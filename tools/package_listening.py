"""Export an existing blind session without rerandomizing or reading its key."""

import argparse
import base64
import csv
import hashlib
import io
import json
from pathlib import Path
import struct
import tempfile
import zipfile

import numpy as np

from corpus import check, run_cli, tag, write_caf

LAYOUTS = {2: "Stereo", 6: "5.1", 12: "7.1.4"}
LABELS = ("R", "A", "B")
HEADER = ["组号", "布局", "码率 kbps", "判断", "现象与时间", "试听编号"]
NOTES = """APAC 0.3.0 同码率盲听

{mode}

每个目录是一组。R 为参考原音，A 和 B 为两版编码后解码的结果。
每组独立随机排列。两份压缩包和离线盲听页的 R、A、B 完全对应。
文件夹标注的码率是被测 APAC 音轨的总目标码率，与试听用 PCM 文件的大小无关。

请在同一组内反复切换 R、A、B，保持播放音量和信号处理设置不变。
留意起音前的杂音、齿音、镲片、声像位置及弱音尾段。
在 scores.csv 中填写“判断”和“现象与时间”，保留其他列。
判断可填“未听出明显退化”“A 明显较差”“B 明显较差”“两者都有问题”“无法判断”。
交回评分时请一并注明耳机或扬声器及实际播放设置。仅供本地私人复核。
"""


def stereo_data(encoded, frames, path):
    """Use the same Float32 CAF writer as the original discrete trials."""
    pcm = base64.b64decode(encoded, validate=True)
    check(len(pcm) == frames * 8, "wrong stereo clip length")
    write_caf(path, np.frombuffer(pcm, dtype="<f4").reshape(frames, 2), 48000)
    try:
        return path.read_bytes()
    finally:
        path.unlink()


def discrete_data(archive, trial, label):
    n = trial["channels"]
    size = n * trial["frames"] * 4
    member = archive.getinfo(f"{trial['trial']}-{label}.caf")
    check(member.file_size == 92 + size, "unexpected CAF size")
    data = archive.read(member)
    check(
        data[:8] == b"caff\0\1\0\0"
        and data[8:12] == b"desc"
        and struct.unpack_from(">d4s5I", data, 20) == (48000, b"lpcm", 3, 4 * n, 1, n, 32)
        and data[52:56] == b"chan"
        and struct.unpack_from(">I", data, 64)[0] == tag(n)
        and data[76:80] == b"data"
        and struct.unpack_from(">qI", data, 80) == (size + 4, 0),
        "inconsistent discrete clip layout",
    )
    return data


def export(session, output):
    html = (session / "listen.html").read_text(encoding="utf-8")
    marker = "const trials="
    check(html.count(marker) == 1, "missing audition data")
    trials = json.loads(html.split(marker, 1)[1].split(";", 1)[0])
    check(trials and len({t["token"] for t in trials}) == len(trials), "duplicate trials")
    check(
        not output.resolve().is_relative_to(Path(__file__).resolve().parents[1]),
        "choose a private destination outside the repository",
    )
    score = io.StringIO(newline="")
    writer = csv.writer(score)
    writer.writerow(HEADER)
    for i, t in enumerate(trials, 1):
        check(
            t["trial"] == i
            and type(t["bps"]) is int
            and t["bps"] > 0
            and t["channels"] in LAYOUTS
            and len(t["audio"]) == 3
            and 0 < t["frames"] <= 30 * 48000
            and len(t["token"]) == 16
            and all(c in "0123456789abcdef" for c in t["token"]),
            "invalid trial",
        )
        writer.writerow([i, LAYOUTS[t["channels"]], t["bps"] // 1000, "", "", "t-" + t["token"]])
    modes = {
        "Headphones-CAF": "耳机试听 · 48 kHz 双声道 Float32 CAF。与盲听页逐样本一致。\n立体声直接播放，5.1 和 7.1.4 已做双耳渲染。请关闭额外空间音频、均衡和响度归一化。",
        "Discrete-CAF": "离散试听 · 48 kHz Float32 CAF，保留原始采样电平和扬声器布局。\n请用支持布局标签的播放器或 DAW 逐声道监听。此包未做双耳渲染或试听增益匹配。\n5.1 顺序为 L R C LFE Ls Rs。7.1.4 在其后增加 Rls Rrs Vhl Vhr Ltr Rtr。",
    }
    output.mkdir(mode=0o700)
    with (
        tempfile.TemporaryDirectory(dir=output) as tmp,
        zipfile.ZipFile(session / "discrete.zip") as raw,
    ):
        for mode, description in modes.items():
            base = "APAC-0.3.0-Audition-" + mode
            path = Path(tmp) / (base + ".zip")
            checksums = []
            with zipfile.ZipFile(path, "x", zipfile.ZIP_DEFLATED, compresslevel=3) as z:
                z.writestr(base + "/README.txt", NOTES.format(mode=description).encode("utf-8-sig"))
                z.writestr(base + "/scores.csv", score.getvalue().encode("utf-8-sig"))
                for t in trials:
                    group = f"{t['trial']:02d}-{LAYOUTS[t['channels']]}-{t['bps'] // 1000}k"
                    for label, encoded in zip(LABELS, t["audio"], strict=True):
                        if mode == "Headphones-CAF":
                            data = stereo_data(encoded, t["frames"], Path(tmp) / "stereo.caf")
                        else:
                            data = discrete_data(raw, t, label)
                        name = f"{group}/{group}-{label}.caf"
                        z.writestr(base + "/" + name, data)
                        checksums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
                z.writestr(base + "/SHA256SUMS", "".join(checksums))
            with zipfile.ZipFile(path) as verify:
                check(verify.testzip() is None, "corrupt listening archive")
        for child in Path(tmp).iterdir():
            child.rename(output / child.name)
    return len(trials)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--session", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    print(export(args.session, args.out), "groups in each private archive")


if __name__ == "__main__":
    run_cli(main)
