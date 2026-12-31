"""Independent source-to-decoded PCM checks. No time or gain matching."""
import math

import numpy as np


def db_amp(v):
    return 20 * math.log10(max(v, 1.e-15))


def bands(x, rate):
    """Integrate Hann-windowed power over 8 bands, with 50% overlap."""
    n = 2048
    edges = np.array([0, 125, 500, 2000, 4000, 8000, 12500, 18000])
    pads = np.pad(x, (n // 2, n))
    blocks = np.lib.stride_tricks.sliding_window_view(pads, n)[::n//2]
    spectrum = np.fft.rfft(np.hanning(n)*blocks, axis=-1)
    power = np.sum(np.abs(spectrum)**2, axis=0)
    power[1:-1] *= 2
    return np.add.reduceat(power, np.ceil(edges * n / rate).astype(int))


def score_channel(x, y, rate, kind, limits, pulse=None):
    # Channel-local metrics. A null SNR denotes zero reference or zero error.
    x, y = x.astype(np.float64), y.astype(np.float64)
    d = y-x
    energy = np.sum(x*x)
    err = np.sum(d*d)
    peak_error = np.max(np.abs(d))
    rms_error = math.sqrt(err/len(x))
    checks = []

    def require(ok, label):
        if not ok:
            checks.append(label)

    stats = dict(peak_error=float(peak_error), peak_frame=int(np.argmax(np.abs(d))),
                 rms_error=rms_error, rms_source=math.sqrt(energy/len(x)),
                 input_peak=float(np.max(np.abs(x))), output_peak=float(np.max(np.abs(y))),
                 snr_db=None, checks=checks)
    if energy == 0:
        require(peak_error == 0, "silent channel")
        return stats
    if err != 0:
        stats["snr_db"] = 10*math.log10(energy/err)
        # An absolute bound is useful for near-silent program channels.
        require(stats["snr_db"] >= limits["snr_db"][kind] or
                (kind == "program" and rms_error <= limits["near_silent_rms"]),
                "source SNR")
    require(peak_error <= limits["peak_error"], "peak error")
    if kind == "over":
        require(abs(stats["input_peak"]-stats["output_peak"]) <= limits["over_peak_error"],
                "over-range amplitude")

    n = limits["block_frames"]
    starts = np.arange(0, len(x), n)
    a = np.add.reduceat(x*x, starts)
    b = np.add.reduceat(d*d, starts)
    rms = np.sqrt(a/np.minimum(n, len(x)-starts))
    valid = (rms >= limits["min_active_rms"]) & (rms >= 0.05*np.max(rms)) & (b > 0)
    if np.any(valid):
        indices = np.flatnonzero(valid)
        idx = indices[np.argmin(a[valid]/b[valid])]
        stats["worst_block_db"] = 10*math.log10(a[idx]/b[idx])
        stats["worst_block_frame"] = int(starts[idx])
        require(stats["worst_block_db"] >= limits["block_snr_db"], "block SNR")

    if stats["rms_source"] >= limits["min_band_rms"]:
        original = bands(x, rate)
        active = original >= np.sum(original)*limits["min_band_energy_fraction"]
        recovered = bands(y, rate)
        error = np.abs(10*np.log10(np.maximum(recovered[active]/original[active], 1.e-30)))
        stats["worst_band_db"] = float(np.max(error))
        stats["worst_band_index"] = int(np.flatnonzero(active)[np.argmax(error)])
        require(stats["worst_band_db"] <= limits["band_error_db"], "band energy")

    if pulse is not None:
        # Include only a known silent interval before this isolated impulse.
        pre = d[pulse-1024:pulse]
        stats["pre_peak_dbfs"] = db_amp(np.max(np.abs(pre)))
        stats["early_peak_dbfs"] = db_amp(np.max(np.abs(pre[:-256])))
        stats["impulse_frame"] = int(np.argmax(np.abs(y)))
        require(stats["impulse_frame"] == pulse, "impulse alignment")
        require(stats["pre_peak_dbfs"] <= limits["pre_peak_dbfs"], "pre-echo")
        require(stats["early_peak_dbfs"] <= limits["early_peak_dbfs"], "early pre-echo")
    return stats


def score(x, y, rate, kind, limits, pulses=None):
    if x.shape != y.shape or not np.isfinite(y).all():
        raise ValueError("invalid decoded shape/values")
    rows = [score_channel(x[:, j], y[:, j], rate, kind, limits,
                          None if pulses is None else pulses[j]) for j in range(x.shape[1])]
    energy = sum(c["rms_source"]**2 for c in rows)
    err = sum(c["rms_error"]**2 for c in rows)
    total = 10*math.log10(energy/err) if energy and err else None
    failures = [f'{i}: {label}' for i, c in enumerate(rows) for label in c["checks"]]
    return dict(snr_db=total, channels=rows, failures=failures)


def negative_controls(limits):
    """Corrupt good PCM deliberately, including unrelated time and gain errors."""
    n, rate = 12288, 48000
    t = np.arange(n)/rate
    x = np.column_stack([0.18*np.sin(2*np.pi*hz*t) for hz in (739, 1889)])
    hit = np.zeros((n, 1))
    hit[7000] = 0.9
    pre = hit.copy()
    pre[6400] = 0.0005
    if score(x, x, rate, "tone", limits)["failures"]:
        raise ValueError("identical signal failed")
    result = {}
    for key, source, output, kind, pulses, failure in (
        ("swap", x, x[:, ::-1], "tone", None, "source SNR"),
        ("delay", x, np.roll(x, 1, axis=0), "tone", None, "source SNR"),
        ("gain", x, x*1.1, "tone", None, "band energy"),
        ("pre", hit, pre, "pulse", [7000], "early pre-echo"),
        ("leak", hit*0, hit*0.001, "silence", None, "silent channel"),
        ("clip", x*7, np.clip(x*7, -1, 1), "over", None, "over-range amplitude"),
    ):
        errors = score(source, output, rate, kind, limits, pulses)["failures"]
        if not any(failure in e for e in errors):
            raise ValueError(f"negative control {key} missed {failure}")
        result[key] = errors
    return result
