import numpy as np
import scipy as scp
import matplotlib.pyplot as plt
import os
import sys
#import pandas as pd
#from glob import glob

LOG_DIR = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tools", "logs")
DEFAULT_RUNS = ["run_Baseline", "run_Candle_Redone"]
NAMES = ("TVOC", "CO2", "H2", "Ethanol")
#runs that get cut off at their first logging dropout; whatever was logged after the gap is thrown away
TRIM_AT_FIRST_DROPOUT = {"run_Candle_Redone"}
DETREND_WINDOW_S = 300  # length of the moving average used as the drift estimate

#loads two csvs that were logged together (tvoc+co2, or h2+ethanol) and share timestamps.
#genfromtxt turns blank/garbled cells into NaN instead of crashing like loadtxt;
#any row where either file is bad gets dropped from both so they stay aligned
def load_the_pair(run_dir, name_a, name_b):
    a = np.genfromtxt(os.path.join(run_dir, f"{name_a}.csv"), delimiter=",", skip_header=1)
    b = np.genfromtxt(os.path.join(run_dir, f"{name_b}.csv"), delimiter=",", skip_header=1)
    n = min(len(a), len(b))
    a, b = a[:n], b[:n]
    good = ~(np.isnan(a).any(axis=1) | np.isnan(b).any(axis=1))
    dropped = n - good.sum()
    if dropped:
        print(f"  dropped {dropped} bad row(s) from {name_a}/{name_b}")
    t = a[good, 0]
    dt = np.diff(t)
    for i in np.flatnonzero(dt > 5 * np.median(dt)):
        print(f"  WARNING: {name_a}/{name_b} has no data from {t[i]:.1f} s to {t[i+1]:.1f} s ({dt[i]:.1f} s gap)")
    return t, a[good, 1], b[good, 1]

#returns (freqs, amplitude) for a real signal sampled at times t
#mean is removed first so the DC spike doesn't swamp everything else.
#scaled by 2/N so the y axis is amplitude in the signal's own units -- raw |FFT| grows
#with the number of samples, which would make a longer run look "bigger" when overlaid
def fft_the_bitch(t, data):
    dt = np.median(np.diff(t))  # sample spacing (1 s for tvoc/co2, 0.05 s for h2/ethanol)
    mag = 2 * np.abs(scp.fft.rfft(data - data.mean())) / len(data)
    freqs = scp.fft.rfftfreq(len(data), d=dt)
    return freqs, mag

#sample variance: sum((x - mean)^2) / (n - 1)
def variance_the_bitch(data):
    n = len(data)
    if n < 2:
        return np.nan
    return np.sum((data - data.mean()) ** 2) / (n - 1)

#variance of each window, same shape as mean_the_bitches output
def variance_the_bitches(groups):
    return np.array([variance_the_bitch(g) for g in groups])

#splits whatever is passed into here in 100 second intervals for a new set of arrays
#probabily will do this pretty naievly so be careful with what is passed into here
def split_the_bitches(t, data, window=100, t0=None):
    # use a shared t0 across sensors so the windows line up between datasets
    if t0 is None:
        t0 = t[0]
    # which window each sample falls in
    idx = ((t - t0) // window).astype(int)
    # indices where the window number changes
    breaks = np.flatnonzero(np.diff(idx)) + 1
    groups = np.split(data, breaks)
    # start time of each window that actually has data
    win_starts = t0 + idx[np.r_[0, breaks]] * window
    return win_starts, groups

#best guess is I'll use this to do a rolling mean for the datasets for actually starting to build correlation
def mean_the_bitches(groups):
    return np.array([g.mean() for g in groups])
    

#loads all four signals for one run folder into a dict so several runs can be passed around together
def load_the_run(run):
    run_dir = os.path.join(LOG_DIR, run)
    print(f"Loading {run}")
    t_processed, tvoc, co2 = load_the_pair(run_dir, "tvoc", "co2")
    t_raw, h2, ethanol = load_the_pair(run_dir, "h2", "ethanol")
    if run in TRIM_AT_FIRST_DROPOUT:
        # earliest gap start across both pairs, so all four signals end at the same time
        gap_starts = [t[i] for t in (t_processed, t_raw) for i in find_the_gaps(t)[:1]]
        if gap_starts:
            t_cut = min(gap_starts)
            keep_p, keep_r = t_processed <= t_cut, t_raw <= t_cut
            print(f"  trimmed at first dropout: keeping {t_processed[0]:.1f} s to {t_cut:.1f} s "
                  f"(dropped {(~keep_p).sum()} tvoc/co2 and {(~keep_r).sum()} h2/ethanol samples)")
            t_processed, tvoc, co2 = t_processed[keep_p], tvoc[keep_p], co2[keep_p]
            t_raw, h2, ethanol = t_raw[keep_r], h2[keep_r], ethanol[keep_r]
    return {
        "name": run.removeprefix("run_"),
        "ts": (t_processed, t_processed, t_raw, t_raw),
        "sigs": (tvoc, co2, h2, ethanol),
    }

#figure title that says which dataset(s) are on it
def title_the_bitch(what, runs):
    return f"{what} — " + " vs ".join(r["name"] for r in runs)

#every run gets the same color in every figure
def color_the_bitch(i):
    return plt.get_cmap("tab10")(i)

#one subplot per signal, every run overlaid on it
def plot_the_bitches(runs, names=NAMES):
    fig, axes = plt.subplots(len(names), 1, sharex=True, figsize=(12, 9))
    for i, run in enumerate(runs):
        for ax, t, x in zip(axes, run["ts"], run["sigs"]):
            t, x = break_the_gaps(t, x)
            ax.plot(t, x, lw=0.6, color=color_the_bitch(i), label=run["name"])
    for ax, name in zip(axes, names):
        ax.set_ylabel(name)
    axes[0].legend(loc="best", fontsize=8)
    axes[-1].set_xlabel("Time since power-up (s)")
    fig.suptitle(title_the_bitch("Raw signals", runs))
    fig.tight_layout()
    plt.show()
    return 0

#autocorrelation at a single time lag (in seconds):
#  r = sum((x_i - mean)(x_{i+k} - mean)) / sum((x_i - mean)^2)
#k is the lag converted to samples using the signal's own sample spacing,
#so 3 s is 3 samples for tvoc/co2 (1 Hz) and 60 samples for h2/ethanol (20 Hz)
def autocorrelate_the_bitch(t, data, lag_s=3.0):
    dt = np.median(np.diff(t))
    k = int(round(lag_s / dt))
    if k <= 0 or k >= len(data):
        return np.nan
    d = data - data.mean()
    denom = np.sum(d ** 2)
    if denom == 0:  # flat signal, autocorrelation undefined
        return np.nan
    return np.sum(d[:-k] * d[k:]) / denom

#per-window mean (left column) and variance (right column) for each signal, every run overlaid
#windows[i] = (win_t, means, variances) for runs[i], each a tuple with one entry per signal
def plot_the_window_bitches(runs, windows, names=NAMES):
    fig, axes = plt.subplots(len(names), 2, sharex=True, figsize=(12, 9))
    for i, (run, (win_t, means, variances)) in enumerate(zip(runs, windows)):
        c = color_the_bitch(i)
        for row, (t, m, v) in enumerate(zip(win_t, means, variances)):
            axes[row, 0].plot(t, m, marker=".", color=c, label=run["name"])
            axes[row, 1].plot(t, v, marker=".", color=c, label=run["name"])
    for row, name in enumerate(names):
        axes[row, 0].set_ylabel(f"{name} mean")
        axes[row, 1].set_ylabel(f"{name} variance")
    axes[0, 0].legend(loc="best", fontsize=8)
    axes[0, 0].set_title("Per-window mean")
    axes[0, 1].set_title("Per-window variance")
    axes[-1, 0].set_xlabel("Window start time (s)")
    axes[-1, 1].set_xlabel("Window start time (s)")
    fig.suptitle(title_the_bitch("100 s windows", runs))
    fig.tight_layout()
    plt.show()
    return 0

#splits a signal into slow drift + everything else using a centered moving average.
#the window is in TIME, not samples: each point is averaged with every sample within
#+/- window_s/2 of it. that means a dropout in the log doesn't make the window reach
#across the gap, and at the start/end of a run it just averages what exists instead
#of padding. centered = uses samples after each point too -- fine for offline analysis,
#but a live version on the RP2350 would have to use a trailing average instead
def detrend_the_bitch(t, data, window_s=DETREND_WINDOW_S):
    csum = np.concatenate(([0.0], np.cumsum(data)))
    lo = np.searchsorted(t, t - window_s / 2, side="left")
    hi = np.searchsorted(t, t + window_s / 2, side="right")
    trend = (csum[hi] - csum[lo]) / (hi - lo)
    return trend, data - trend

#indices where the time step is much bigger than normal (logging dropouts)
def find_the_gaps(t, factor=5):
    dt = np.diff(t)
    return np.flatnonzero(dt > factor * np.median(dt))

#puts a NaN at each gap so matplotlib breaks the line instead of drawing straight across it
def break_the_gaps(t, *ys):
    idx = find_the_gaps(t) + 1
    return (np.insert(t, idx, np.nan),) + tuple(np.insert(y, idx, np.nan) for y in ys)

#left: raw signal with the moving-average drift on top. right: what is left after removing it.
#every run overlaid; the raw trace is faded and its drift line is the same color at full strength
def plot_the_detrended_bitches(runs, trends, resids, window_s, names=NAMES):
    fig, axes = plt.subplots(len(names), 2, sharex=True, figsize=(12, 9))
    for i, (run, run_trends, run_resids) in enumerate(zip(runs, trends, resids)):
        c = color_the_bitch(i)
        for row, (t, x, tr, r) in enumerate(zip(run["ts"], run["sigs"], run_trends, run_resids)):
            t, x, tr, r = break_the_gaps(t, x, tr, r)
            axes[row, 0].plot(t, x, lw=0.6, color=c, alpha=0.35)
            axes[row, 0].plot(t, tr, lw=1.5, color=c, label=f"{run['name']} ({window_s:.0f} s moving avg)")
            axes[row, 1].plot(t, r, lw=0.6, color=c, alpha=0.7, label=run["name"])
    for row, name in enumerate(names):
        axes[row, 0].set_ylabel(name)
        axes[row, 1].axhline(0, color="k", lw=0.5)
        axes[row, 1].set_ylabel(f"{name} - drift")
    axes[0, 0].legend(loc="best", fontsize=8)
    axes[0, 0].set_title("Raw (faded) + drift estimate")
    axes[0, 1].set_title("Detrended (residual)")
    axes[-1, 0].set_xlabel("Time since power-up (s)")
    axes[-1, 1].set_xlabel("Time since power-up (s)")
    fig.suptitle(title_the_bitch("Drift removal", runs))
    fig.tight_layout()
    plt.show()
    return 0

#ffts[i] = the 4 (freqs, amplitude) pairs for runs[i]
def plot_the_fft_bitches(runs, ffts, names=NAMES):
    fig, axes = plt.subplots(len(names), 1, figsize=(12, 9))
    for i, (run, run_ffts) in enumerate(zip(runs, ffts)):
        for ax, (freqs, mag) in zip(axes, run_ffts):
            ax.plot(freqs, mag, lw=0.6, color=color_the_bitch(i), alpha=0.8, label=run["name"])
    for ax, name in zip(axes, names):
        ax.set_ylabel(f"{name} amplitude")
    axes[0].legend(loc="best", fontsize=8)
    axes[-1].set_xlabel("Frequency (Hz)")
    fig.suptitle(title_the_bitch("FFT", runs))
    fig.tight_layout()
    plt.show()
    return 0

#all the numbers for one run, printed under a header with the run's name
def print_the_bitches(run, resids):
    print(f"\n===== {run['name']} =====")
    print("Variance (whole run):")
    for name, sig in zip(NAMES, run["sigs"]):
        print(f"  {name:8s} {variance_the_bitch(sig):.4f}")

    print("Autocorrelation (lag = 3 s):")
    for name, t, sig in zip(NAMES, run["ts"], run["sigs"]):
        print(f"  {name:8s} {autocorrelate_the_bitch(t, sig, lag_s=3.0):.4f}")

    print(f"After removing {DETREND_WINDOW_S} s moving-average drift:")
    print(f"  {'':8s} {'raw var':>12s} {'resid var':>10s} {'resid std':>10s} {'% var = drift':>14s} {'autocorr@3s':>12s}")
    for name, t, x, r in zip(NAMES, run["ts"], run["sigs"], resids):
        v_raw, v_res = variance_the_bitch(x), variance_the_bitch(r)
        drift_pct = 100 * (1 - v_res / v_raw) if v_raw > 0 else np.nan
        print(f"  {name:8s} {v_raw:12.2f} {v_res:10.2f} {np.sqrt(v_res):10.2f} {drift_pct:13.1f}% "
              f"{autocorrelate_the_bitch(t, r, lag_s=3.0):12.4f}")

#100 s windows for one run: returns (win_t, means, variances), one entry per signal
def window_the_bitches(run):
    # common start so tvoc/co2 windows align with h2/ethanol windows
    t0 = min(t[0] for t in run["ts"])
    splits = [split_the_bitches(t, x, t0=t0) for t, x in zip(run["ts"], run["sigs"])]
    win_t = tuple(wt for wt, _ in splits)
    means = tuple(mean_the_bitches(g) for _, g in splits)
    variances = tuple(variance_the_bitches(g) for _, g in splits)
    return win_t, means, variances

#Pulling in data to then send to various functions to start to build a correlation matrix
#  python correlation.py                                  -> Baseline and Candle_Redone overlaid
#  python correlation.py run_Baseline run_Candle          -> any runs you name, overlaid
#  python correlation.py --separate                       -> same runs, but one set of figures per run
def main():
    args = sys.argv[1:]
    separate = "--separate" in args
    run_names = [a for a in args if not a.startswith("--")] or DEFAULT_RUNS
    runs = [load_the_run(r) for r in run_names]

    # do the math for every run first, then plot
    ffts = [tuple(fft_the_bitch(t, x) for t, x in zip(run["ts"], run["sigs"])) for run in runs]
    windows = [window_the_bitches(run) for run in runs]
    trends, resids = [], []
    for run in runs:
        tr, rs = zip(*(detrend_the_bitch(t, x) for t, x in zip(run["ts"], run["sigs"])))
        trends.append(tr)
        resids.append(rs)

    for run, rs in zip(runs, resids):
        print_the_bitches(run, rs)

    # overlaid: one figure per plot type with every run on it.
    # separate: the same figures, but drawn once per run (each titled with that run's name)
    groups = [[i] for i in range(len(runs))] if separate else [list(range(len(runs)))]
    for idx in groups:
        pick = lambda xs: [xs[i] for i in idx]
        plot_the_bitches(pick(runs))
        plot_the_fft_bitches(pick(runs), pick(ffts))
        plot_the_window_bitches(pick(runs), pick(windows))
        plot_the_detrended_bitches(pick(runs), pick(trends), pick(resids), DETREND_WINDOW_S)


if __name__ == "__main__":
    main()
