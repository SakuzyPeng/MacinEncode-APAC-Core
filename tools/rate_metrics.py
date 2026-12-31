"""Bounded-memory objective measurements for complete target-rate programmes."""
import hashlib
import math

import numpy as np

from corpus import check

HOP = 1024
BLOCK = HOP * 48
HANN = np.hanning(2*HOP)


class BandEnergy:
    """Accumulate the same centered Hann windows as metrics.bands, across reads."""

    def __init__(self, rate, n):
        self.previous = np.zeros((HOP, n))
        edge = np.array([0, 125, 500, 2000, 4000, 8000, 12500, 18000])
        self.indices = np.ceil(edge * (2*HOP) / rate).astype(int)
        self.power = np.zeros((len(edge), n))

    def add(self, block, last):
        # Start at -1024. At EOF include the final half-window of the recording.
        missing = (-len(block)) % HOP
        tail = HOP if last else 0
        x = np.vstack([self.previous, block, np.zeros((missing+tail, block.shape[1]))])
        windows = np.lib.stride_tricks.sliding_window_view(x, 2*HOP, axis=0)[::HOP]
        spectra = np.fft.rfft(windows * HANN)
        power = np.sum(np.abs(spectra)**2, axis=0)
        power[:, 1:-1] *= 2
        self.power += np.add.reduceat(power, self.indices, axis=1).T
        self.previous[:] = x[-HOP:]


def read(file, frames, channels, h):
    data = file.read(frames*channels*4)
    check(len(data) == frames*channels*4, "short PCM block")
    h.update(data)
    x = np.frombuffer(data, dtype='<f4').reshape(frames, channels).astype(float)
    check(np.isfinite(x).all(), "nonfinite input or decoded sample")
    return x


def snr(energy, noise):
    return 10*math.log10(energy/noise) if energy and noise else None


def stats(reference, rust, native, rate, frames, channels, limits, gates):
    """Each entry is (path, byte offset, expected PCM digest or None)."""
    src, trial, apple = reference[0], rust[0], native[0]
    hashes = [hashlib.sha256() for _ in range(3)]
    energy, errors, native_noise = [], [], np.zeros(channels)
    original, decoded = BandEnergy(rate, channels), BandEnergy(rate, channels)
    residual = BandEnergy(rate, channels)
    peak = np.zeros(channels)
    maximum, mismatches, first = 0., 0, None
    with src.open('rb') as a, trial.open('rb') as b, apple.open('rb') as c:
        for file, entry in zip((a, b, c), (reference, rust, native)):
            file.seek(entry[1])
        for start in range(0, frames, BLOCK):
            count = min(BLOCK, frames-start)
            x, y, z = [read(f, count, channels, h) for f, h in zip((a, b, c), hashes)]
            difference = np.abs(y-z)
            bad = difference > limits['decoder_absolute']+limits['decoder_relative']*np.abs(z)
            mismatches += int(np.count_nonzero(bad))
            if first is None and bad.any():
                pos, ch = np.unravel_index(np.argmax(bad), bad.shape)
                first = [int(start+pos), int(ch)]
            maximum = max(maximum, float(np.max(difference)))
            peak = np.maximum(peak, np.max(np.maximum(np.abs(y-x), np.abs(z-x)), axis=0))
            native_noise += np.sum((z-x)**2, axis=0)
            starts = np.arange(0, count, HOP)
            energy.append(np.add.reduceat(x*x, starts, axis=0))
            errors.append(np.add.reduceat((y-x)**2, starts, axis=0))
            last = start+count == frames
            original.add(x, last)
            decoded.add(y, last)
            residual.add(y-x, last)
        for f in (a, b, c):
            check(not f.read(1), "unexpected data after PCM")
    for h, entry in zip(hashes, (reference, rust, native)):
        check(entry[2] is None or entry[2] == h.hexdigest(), "PCM digest mismatch")
    e, d = np.vstack(energy), np.vstack(errors)
    block_frames = np.minimum(HOP, frames-np.arange(0, frames, HOP))
    rms = np.sqrt(e/block_frames[:, None])
    rows, failures = [], []
    if mismatches:
        failures.append('decoder tolerance')
    lfe = [3, 9] if channels == 24 else [3] if channels >= 6 else []
    full = [i for i in range(channels) if i not in lfe]
    core = slice(1, 6)  # 125 Hz through 12.5 kHz

    def grouped(indices):
        return dict(snr_db=snr(e[:, indices].sum(), d[:, indices].sum()),
                    core_snr_db=snr(original.power[core, indices].sum(),
                                    residual.power[core, indices].sum()),
                    error_fraction=float(d[:, indices].sum()/d.sum()) if d.sum() else 0.)

    for ch in range(channels):
        power, noise = float(e[:, ch].sum()), float(d[:, ch].sum())
        rms_error = math.sqrt(max(noise, float(native_noise[ch]))/frames)
        values = dict(snr_db=snr(power, noise), native_snr_db=snr(power, float(native_noise[ch])),
                      rms_source=math.sqrt(power/frames), rms_error=rms_error,
                      peak_error=float(peak[ch]))
        src = original.power[:, ch]
        out = decoded.power[:, ch]
        values.update(lfe=ch in lfe,
                      core_snr_db=snr(src[core].sum(), residual.power[core, ch].sum()),
                      band_snr_db=[snr(a, b) for a, b in zip(src, residual.power[:, ch])],
                      band_change_db=[10*math.log10(max(b/a, 1e-30)) if a else None
                                      for a, b in zip(src, out)])
        if not power:
            if peak[ch]:
                failures.append(f'{ch}: silent speaker')
        elif rms_error > limits['near_silent_rms']:
            if any(v is not None and v < gates['channel_snr_db'] for v in
                   (values['snr_db'], values['native_snr_db'])):
                failures.append(f'{ch}: channel SNR')
        active = (rms[:, ch] >= max(limits['min_active_rms'], 0.05*rms[:, ch].max()))
        if active.any():
            ratios = np.divide(e[:, ch], d[:, ch], out=np.full(len(e), np.inf), where=d[:, ch] > 0)
            nums = np.flatnonzero(active)
            # Use an actual active block at the first percentile, including
            # perfectly reconstructed blocks in the population.
            ranked = nums[np.argsort(ratios[nums])]
            for label, pos in [('worst', 0), ('p01', len(ranked)//100)]:
                idx = ranked[pos]
                values[label+'_block_db'] = snr(e[idx, ch], d[idx, ch])
                values[label+'_block_frame'] = int(idx*HOP)
            if values['p01_block_db'] is not None and values['p01_block_db'] < gates['p01_block_db']:
                failures.append(f'{ch}: active blocks')
        if values['rms_source'] >= limits['min_band_rms']:
            src_power = original.power[:, ch]
            bands = src_power >= src_power.sum()*limits['min_band_energy_fraction']
            diff = np.abs(10*np.log10(np.maximum(decoded.power[bands, ch]/src_power[bands], 1.e-30)))
            values['worst_band_db'] = float(np.max(diff))
            if values['worst_band_db'] > gates['band_error_db']:
                failures.append(f'{ch}: band energy')
        rows.append(values)
    total = snr(float(e.sum()), float(d.sum()))
    if total is not None and total < gates['total_snr_db']:
        failures.append('program SNR')
    return dict(input_sha256=hashes[0].hexdigest(), pcm_sha256=hashes[1].hexdigest(),
                native_sha256=hashes[2].hexdigest(), snr_db=total, speakers=rows,
                decoder_max_abs=maximum, decoder_mismatches=mismatches,
                first_mismatch=first, failures=failures, full_range=grouped(full),
                lfe=grouped(lfe) if lfe else None)
