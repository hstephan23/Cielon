#!/usr/bin/env python3
"""Muted notification sound packs for Cielon; standard-library stereo PCM.

Generates 11 selectable muted packs (33 stereo 48 kHz 16-bit PCM WAV cues),
all calibrated to Cielon's whisper-quiet, felt-damped dynamic pocket
(peak ~ -19.5 dBFS, RMS ~ -40 to -42.5 dBFS, ~0.44-0.58s):

- liquid:    Muted water-drop taps with soft, felt-damped notes
- marimba:   Soft yarn-mallet rosewood marimba notes
- kalimba:   Warm hollow mahogany thumb-piano plucks
- woodblock: Dry studio temple-block wooden knocks
- handdrum:  Soft palm and fingertip skin-drum taps
- brush:     Quiet jazz brush whispers on a coated drumhead
- tom:       Felt-mallet muted studio toms
- feltpiano: Intimate upright piano with a wool muffler rail
- rhodes:    Mellow low-velocity vintage electric tine piano
- upright:   Tight palm-muted acoustic piano keys
- pebble:    Smooth river-stone taps with warm hollow decay

Pure Python stdlib synthesis, deterministic PRNG, zero external samples.
"""
import argparse
import math
from pathlib import Path
import random
import struct
import wave

RATE = 48000

# Partial lists: (freq_ratio, rel_amp, decay_scale)
TIMBRES = {
    "felt_glass": [(1.0, 1.00, 1.00), (2.0, 0.065, 0.32)],
    "warm_drop": [(1.0, 1.00, 1.00), (2.0, 0.090, 0.36)],
    "smoked": [(1.0, 1.00, 1.00), (2.0, 0.040, 0.25)],
    # Marimba / rosewood bar: warm fundamental + rapid muted 4x overtone
    "marimba": [(1.0, 1.00, 1.00), (2.0, 0.05, 0.30), (3.98, 0.14, 0.15)],
    # Kalimba / thumb piano: hollow box + faint metallic tine ping fading fast
    "kalimba": [(1.0, 1.00, 1.00), (2.0, 0.09, 0.40), (2.92, 0.10, 0.14)],
    # Studio woodblock: tight hollow cavity modes
    "woodblock": [(1.0, 1.00, 1.00), (1.58, 0.24, 0.42), (2.42, 0.10, 0.18)],
    # Felt upright piano: mellow fundamental + quickly damped 2nd/3rd harmonics
    "feltpiano": [(1.0, 1.00, 1.00), (2.0, 0.20, 0.48), (3.0, 0.045, 0.22)],
    # Warm Rhodes: pure sine bell bar + soft brief bark on 2nd/3rd
    "rhodes": [(1.0, 1.00, 1.00), (2.0, 0.13, 0.30), (3.0, 0.06, 0.16)],
    # Palm-muted acoustic keys: tighter warm harmonic profile
    "upright": [(1.0, 1.00, 1.00), (2.0, 0.24, 0.36), (3.0, 0.07, 0.18), (4.0, 0.025, 0.10)],
    # River stone: compact mineral body resonance
    "stone": [(1.0, 1.00, 1.00), (1.73, 0.18, 0.32), (2.61, 0.07, 0.14)],
}


def pan_gains(pan: float) -> tuple[float, float]:
    angle = (pan + 1.0) * (math.pi / 4.0)
    return math.cos(angle), math.sin(angle)


def add_tap(buf_l, buf_r, center, amp, width, pan):
    gl, gr = pan_gains(pan)
    n = len(buf_l)
    i0 = max(0, round((center - 5.0 * width) * RATE))
    i1 = min(n, round((center + 5.0 * width) * RATE))
    for i in range(i0, i1):
        x = (i / RATE - center) / width
        s = amp * (1.0 - 2.0 * x * x) * math.exp(-x * x)
        buf_l[i] += s * gl
        buf_r[i] += s * gr


def add_glide(buf_l, buf_r, start, f0, f1, amp, decay, pan, attack_s=0.0025, glide_ratio=0.45):
    gl, gr = pan_gains(pan)
    n = len(buf_l)
    i0 = max(0, round(start * RATE))
    i1 = min(n, round((start + decay * 7.5) * RATE))
    phase = 0.0
    tau = max(decay * glide_ratio, 0.002)
    for i in range(i0, i1):
        u = i / RATE - start
        freq = f1 + (f0 - f1) * math.exp(-u / tau)
        phase += 2.0 * math.pi * freq / RATE
        attack = 1.0 - math.exp(-u / attack_s)
        env = attack * math.exp(-u / decay)
        s = amp * env * math.sin(phase)
        buf_l[i] += s * gl
        buf_r[i] += s * gr


def add_drum(buf_l, buf_r, start, base_freq, pitch_drop, amp, decay, pan, overtone=0.14, attack_s=0.002):
    """Pitched skin-membrane tap (hand drum / muted tom) with warm body drop."""
    gl, gr = pan_gains(pan)
    n = len(buf_l)
    i0 = max(0, round(start * RATE))
    i1 = min(n, round((start + decay * 7.5) * RATE))
    ph1 = 0.0
    ph2 = 0.0
    for i in range(i0, i1):
        u = i / RATE - start
        f = base_freq * (1.0 + pitch_drop * math.exp(-u / 0.015))
        ph1 += 2.0 * math.pi * f / RATE
        ph2 += 2.0 * math.pi * (f * 1.59) / RATE
        atk = 1.0 - math.exp(-u / attack_s)
        env1 = atk * math.exp(-u / decay)
        env2 = atk * math.exp(-u / (decay * 0.28))
        s = amp * (env1 * math.sin(ph1) + overtone * env2 * math.sin(ph2))
        buf_l[i] += s * gl
        buf_r[i] += s * gr


def add_brush(buf_l, buf_r, start, amp, decay, pan, cutoff_hz=1200.0, seed=42):
    """Soft deterministic band-limited brush swish on a coated drumhead."""
    gl, gr = pan_gains(pan)
    rng = random.Random(seed)
    n = len(buf_l)
    i0 = max(0, round(start * RATE))
    i1 = min(n, round((start + decay * 7.0) * RATE))
    # Simple one-pole lowpass + one-pole highpass (~320 Hz..cutoff_hz) for warm silk brush
    alpha_lp = (2.0 * math.pi * cutoff_hz / RATE) / (1.0 + 2.0 * math.pi * cutoff_hz / RATE)
    alpha_hp = 1.0 / (1.0 + 2.0 * math.pi * 320.0 / RATE)
    lp_l = lp_r = 0.0
    hp_l = hp_r = 0.0
    prev_l = prev_r = 0.0
    for i in range(i0, i1):
        u = i / RATE - start
        atk = 1.0 - math.exp(-u / 0.007)
        env = amp * atk * math.exp(-u / decay)
        nl = rng.uniform(-1.0, 1.0)
        nr = 0.65 * nl + 0.35 * rng.uniform(-1.0, 1.0)
        lp_l += alpha_lp * (nl - lp_l)
        lp_r += alpha_lp * (nr - lp_r)
        hp_l = alpha_hp * (hp_l + lp_l - prev_l)
        hp_r = alpha_hp * (hp_r + lp_r - prev_r)
        prev_l, prev_r = lp_l, lp_r
        buf_l[i] += hp_l * env * gl
        buf_r[i] += hp_r * env * gr


def add_tone(buf_l, buf_r, start, base_freq, amp, decay, timbre, pan, attack_s=0.008, tremolo_hz=0.0):
    gl, gr = pan_gains(pan)
    partials = TIMBRES[timbre]
    n = len(buf_l)
    i0 = max(0, round(start * RATE))
    for ratio, level, d_scale in partials:
        p_decay = decay * d_scale
        freq = base_freq * ratio
        wl = 2.0 * math.pi * (freq - 0.12)
        wr = 2.0 * math.pi * (freq + 0.12)
        i1 = min(n, round((start + p_decay * 7.5) * RATE))
        for i in range(i0, i1):
            u = i / RATE - start
            attack = 1.0 - math.exp(-u / attack_s)
            env = amp * level * attack * math.exp(-u / p_decay)
            if tremolo_hz > 0.0:
                l_mod = 1.0 + 0.08 * math.sin(2.0 * math.pi * tremolo_hz * u)
                r_mod = 1.0 - 0.08 * math.sin(2.0 * math.pi * tremolo_hz * u)
                buf_l[i] += env * math.sin(wl * u) * gl * l_mod
                buf_r[i] += env * math.sin(wr * u) * gr * r_mod
            else:
                buf_l[i] += env * math.sin(wl * u) * gl
                buf_r[i] += env * math.sin(wr * u) * gr


def finalize(dry_l, dry_r, tone_l, tone_r, refl_gain=0.045, target_peak_db=-19.4, target_rms_ceil_db=-39.8):
    n = len(dry_l)
    d_l, d_r = round(0.022 * RATE), round(0.031 * RATE)
    fade_in = round(0.003 * RATE)
    fade_out = round(0.060 * RATE)

    raw = []
    peak = 0.0
    sq_sum = 0.0
    for i in range(n):
        rl = refl_gain * tone_r[i - d_l] if i >= d_l else 0.0
        rr = refl_gain * tone_l[i - d_r] if i >= d_r else 0.0
        fin = min(1.0, i / fade_in) if fade_in > 0 else 1.0
        fout = min(1.0, (n - 1 - i) / fade_out) if fade_out > 0 else 1.0
        env = fin * fout
        vl = (dry_l[i] + tone_l[i] + rl) * env
        vr = (dry_r[i] + tone_r[i] + rr) * env
        peak = max(peak, abs(vl), abs(vr))
        sq_sum += vl * vl + vr * vr
        raw.append((vl, vr))

    rms = math.sqrt(sq_sum / (2 * n))
    # Calibrate smoothly to Cielon's muted pocket without ever exceeding either peak or RMS ceiling
    target_peak = 10.0 ** (target_peak_db / 20.0)
    target_rms = 10.0 ** (target_rms_ceil_db / 20.0)
    gain = min(target_peak / max(peak, 1e-9), target_rms / max(rms, 1e-9))
    frames = [(l * gain, r * gain) for l, r in raw]
    final_peak = peak * gain
    final_rms = rms * gain
    assert final_peak < 0.14, f"Cue too hot ({final_peak:.3f})"
    return frames, final_peak, final_rms


def blank(duration):
    n = round(duration * RATE)
    return [0.0] * n, [0.0] * n, [0.0] * n, [0.0] * n


def build_all():
    cues = {}

    # 1. Cielon Liquid — muted water-drop taps + felt-damped notes
    def liquid_done():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.010, 0.14, 0.00115, -0.10)
        add_tap(dl, dr, 0.108, 0.16, 0.00145, 0.08)
        add_glide(tl, tr, 0.012, 280.0, 390.0, 0.032, 0.014, -0.10)
        add_glide(tl, tr, 0.110, 350.0, 440.0, 0.028, 0.015, 0.08)
        add_tone(tl, tr, 0.112, 293.66, 0.048, 0.082, "warm_drop", -0.06, attack_s=0.009)
        add_tone(tl, tr, 0.118, 440.00, 0.030, 0.068, "felt_glass", 0.12, attack_s=0.009)
        return finalize(dl, dr, tl, tr)

    def liquid_request():
        dl, dr, tl, tr = blank(0.54)
        add_tap(dl, dr, 0.010, 0.13, 0.00130, -0.12)
        add_tap(dl, dr, 0.148, 0.16, 0.00105, 0.12)
        add_glide(tl, tr, 0.012, 250.0, 330.0, 0.028, 0.014, -0.12)
        add_glide(tl, tr, 0.150, 330.0, 460.0, 0.034, 0.014, 0.12)
        add_tone(tl, tr, 0.022, 261.63, 0.034, 0.062, "felt_glass", -0.12, attack_s=0.009)
        add_tone(tl, tr, 0.158, 392.00, 0.044, 0.082, "warm_drop", 0.12, attack_s=0.009)
        return finalize(dl, dr, tl, tr)

    def liquid_attention():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.16, 0.00150, -0.08)
        add_tap(dl, dr, 0.164, 0.15, 0.00165, 0.08)
        add_glide(tl, tr, 0.012, 340.0, 260.0, 0.028, 0.015, -0.08)
        add_glide(tl, tr, 0.166, 280.0, 210.0, 0.026, 0.016, 0.08)
        add_tone(tl, tr, 0.022, 329.63, 0.038, 0.065, "smoked", -0.08, attack_s=0.009)
        add_tone(tl, tr, 0.174, 246.94, 0.046, 0.085, "smoked", 0.08, attack_s=0.009)
        return finalize(dl, dr, tl, tr)

    cues["liquid-done"] = liquid_done()
    cues["liquid-request"] = liquid_request()
    cues["liquid-attention"] = liquid_attention()

    # 2. Soft Marimba — yarn-mallet rosewood bars
    def marimba_done():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.010, 0.09, 0.0014, -0.12)
        add_tap(dl, dr, 0.115, 0.10, 0.0016, 0.10)
        add_tone(tl, tr, 0.010, 392.00, 0.055, 0.070, "marimba", -0.14, attack_s=0.004)
        add_tone(tl, tr, 0.115, 293.66, 0.072, 0.092, "marimba", 0.10, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.04)

    def marimba_request():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.010, 0.09, 0.0015, -0.14)
        add_tap(dl, dr, 0.138, 0.10, 0.0013, 0.14)
        add_tone(tl, tr, 0.010, 293.66, 0.058, 0.068, "marimba", -0.14, attack_s=0.004)
        add_tone(tl, tr, 0.138, 392.00, 0.068, 0.088, "marimba", 0.14, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.04)

    def marimba_attention():
        dl, dr, tl, tr = blank(0.54)
        add_tap(dl, dr, 0.010, 0.10, 0.0017, -0.10)
        add_tap(dl, dr, 0.160, 0.10, 0.0018, 0.10)
        add_tone(tl, tr, 0.010, 349.23, 0.060, 0.070, "marimba", -0.10, attack_s=0.004)
        add_tone(tl, tr, 0.160, 261.63, 0.068, 0.090, "marimba", 0.10, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.04)

    cues["marimba-done"] = marimba_done()
    cues["marimba-request"] = marimba_request()
    cues["marimba-attention"] = marimba_attention()

    # 3. Thumb Piano (Kalimba) — hollow mahogany plucks
    def kalimba_done():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.010, 0.10, 0.00075, -0.14)
        add_tap(dl, dr, 0.104, 0.11, 0.00085, 0.12)
        add_drum(tl, tr, 0.104, 185.0, 0.08, 0.022, 0.042, 0.0, overtone=0.05)
        add_tone(tl, tr, 0.010, 440.00, 0.046, 0.068, "kalimba", -0.16, attack_s=0.003)
        add_tone(tl, tr, 0.104, 329.63, 0.064, 0.096, "kalimba", 0.14, attack_s=0.003)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    def kalimba_request():
        dl, dr, tl, tr = blank(0.54)
        add_tap(dl, dr, 0.010, 0.10, 0.00080, -0.16)
        add_tap(dl, dr, 0.142, 0.11, 0.00072, 0.16)
        add_tone(tl, tr, 0.010, 329.63, 0.052, 0.068, "kalimba", -0.16, attack_s=0.003)
        add_tone(tl, tr, 0.142, 493.88, 0.056, 0.092, "kalimba", 0.16, attack_s=0.003)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    def kalimba_attention():
        dl, dr, tl, tr = blank(0.54)
        add_tap(dl, dr, 0.010, 0.11, 0.00090, -0.10)
        add_tap(dl, dr, 0.158, 0.10, 0.00095, 0.10)
        add_tone(tl, tr, 0.010, 392.00, 0.054, 0.066, "kalimba", -0.10, attack_s=0.003)
        add_tone(tl, tr, 0.158, 293.66, 0.062, 0.090, "kalimba", 0.10, attack_s=0.003)
        return finalize(dl, dr, tl, tr, refl_gain=0.04)

    cues["kalimba-done"] = kalimba_done()
    cues["kalimba-request"] = kalimba_request()
    cues["kalimba-attention"] = kalimba_attention()

    # 4. Studio Woodblock — dry hollow wooden temple knocks
    def woodblock_done():
        dl, dr, tl, tr = blank(0.42)
        add_tap(dl, dr, 0.009, 0.13, 0.00068, -0.12)
        add_tap(dl, dr, 0.102, 0.15, 0.00082, 0.10)
        add_tone(tl, tr, 0.009, 540.0, 0.055, 0.032, "woodblock", -0.12, attack_s=0.0018)
        add_tone(tl, tr, 0.102, 420.0, 0.072, 0.046, "woodblock", 0.10, attack_s=0.0018)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def woodblock_request():
        dl, dr, tl, tr = blank(0.46)
        add_tap(dl, dr, 0.009, 0.13, 0.00082, -0.14)
        add_tap(dl, dr, 0.140, 0.15, 0.00068, 0.14)
        add_tone(tl, tr, 0.009, 430.0, 0.060, 0.036, "woodblock", -0.14, attack_s=0.0018)
        add_tone(tl, tr, 0.140, 560.0, 0.068, 0.044, "woodblock", 0.14, attack_s=0.0018)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def woodblock_attention():
        dl, dr, tl, tr = blank(0.48)
        add_tap(dl, dr, 0.009, 0.15, 0.00090, -0.10)
        add_tap(dl, dr, 0.165, 0.14, 0.00095, 0.10)
        add_tone(tl, tr, 0.009, 460.0, 0.062, 0.038, "woodblock", -0.10, attack_s=0.0018)
        add_tone(tl, tr, 0.165, 360.0, 0.070, 0.048, "woodblock", 0.10, attack_s=0.0018)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    cues["woodblock-done"] = woodblock_done()
    cues["woodblock-request"] = woodblock_request()
    cues["woodblock-attention"] = woodblock_attention()

    # 5. Soft Hand Drum — warm skin-head palm & fingertip taps
    def handdrum_done():
        dl, dr, tl, tr = blank(0.48)
        add_tap(dl, dr, 0.009, 0.09, 0.0012, -0.12)
        add_tap(dl, dr, 0.108, 0.11, 0.0018, 0.06)
        add_drum(tl, tr, 0.009, 255.0, 0.28, 0.052, 0.048, -0.12, overtone=0.14)
        add_drum(tl, tr, 0.108, 178.0, 0.34, 0.082, 0.086, 0.06, overtone=0.10)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def handdrum_request():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.009, 0.10, 0.0016, -0.12)
        add_tap(dl, dr, 0.136, 0.09, 0.0011, 0.12)
        add_drum(tl, tr, 0.009, 185.0, 0.28, 0.064, 0.056, -0.12, overtone=0.10)
        add_drum(tl, tr, 0.136, 285.0, 0.30, 0.070, 0.074, 0.12, overtone=0.16)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def handdrum_attention():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.009, 0.11, 0.0017, -0.08)
        add_tap(dl, dr, 0.162, 0.11, 0.0019, 0.08)
        add_drum(tl, tr, 0.009, 215.0, 0.26, 0.068, 0.058, -0.08, overtone=0.11)
        add_drum(tl, tr, 0.162, 162.0, 0.28, 0.080, 0.084, 0.08, overtone=0.09)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    cues["handdrum-done"] = handdrum_done()
    cues["handdrum-request"] = handdrum_request()
    cues["handdrum-attention"] = handdrum_attention()

    # 6. Brush Snare — quiet silk brush whispers on a coated head
    def brush_done():
        dl, dr, tl, tr = blank(0.48)
        add_tap(dl, dr, 0.010, 0.08, 0.0011, -0.10)
        add_brush(tl, tr, 0.010, 0.070, 0.042, -0.12, cutoff_hz=1150.0, seed=101)
        add_brush(tl, tr, 0.108, 0.095, 0.078, 0.10, cutoff_hz=920.0, seed=102)
        add_drum(tl, tr, 0.108, 225.0, 0.14, 0.042, 0.052, 0.06, overtone=0.08)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def brush_request():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.010, 0.08, 0.0012, -0.12)
        add_brush(tl, tr, 0.010, 0.075, 0.046, -0.14, cutoff_hz=980.0, seed=201)
        add_brush(tl, tr, 0.140, 0.095, 0.066, 0.14, cutoff_hz=1450.0, seed=202)
        add_drum(tl, tr, 0.140, 290.0, 0.15, 0.040, 0.048, 0.12, overtone=0.10)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def brush_attention():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.010, 0.09, 0.0014, -0.08)
        add_brush(tl, tr, 0.010, 0.085, 0.050, -0.10, cutoff_hz=1050.0, seed=301)
        add_brush(tl, tr, 0.162, 0.090, 0.068, 0.10, cutoff_hz=780.0, seed=302)
        add_drum(tl, tr, 0.010, 240.0, 0.14, 0.038, 0.048, -0.08, overtone=0.07)
        add_drum(tl, tr, 0.162, 185.0, 0.14, 0.046, 0.058, 0.08, overtone=0.07)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    cues["brush-done"] = brush_done()
    cues["brush-request"] = brush_request()
    cues["brush-attention"] = brush_attention()

    # 7. Muted Toms — felt-mallet damped studio toms
    def tom_done():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.010, 0.08, 0.0018, -0.16)
        add_tap(dl, dr, 0.118, 0.09, 0.0021, 0.14)
        add_drum(tl, tr, 0.010, 275.0, 0.18, 0.062, 0.072, -0.16, overtone=0.07, attack_s=0.004)
        add_drum(tl, tr, 0.118, 196.0, 0.16, 0.082, 0.096, 0.14, overtone=0.06, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    def tom_request():
        dl, dr, tl, tr = blank(0.54)
        add_tap(dl, dr, 0.010, 0.08, 0.0020, -0.16)
        add_tap(dl, dr, 0.146, 0.09, 0.0017, 0.16)
        add_drum(tl, tr, 0.010, 196.0, 0.16, 0.068, 0.068, -0.16, overtone=0.06, attack_s=0.004)
        add_drum(tl, tr, 0.146, 293.66, 0.18, 0.072, 0.088, 0.16, overtone=0.08, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    def tom_attention():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.09, 0.0020, -0.10)
        add_tap(dl, dr, 0.170, 0.09, 0.0022, 0.10)
        add_drum(tl, tr, 0.010, 220.0, 0.15, 0.070, 0.072, -0.10, overtone=0.06, attack_s=0.004)
        add_drum(tl, tr, 0.170, 164.81, 0.15, 0.082, 0.094, 0.10, overtone=0.05, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    cues["tom-done"] = tom_done()
    cues["tom-request"] = tom_request()
    cues["tom-attention"] = tom_attention()

    # 8. Felt Piano — intimate wool-muffled upright piano
    def feltpiano_done():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.08, 0.0019, -0.10)
        add_tap(dl, dr, 0.118, 0.09, 0.0020, 0.08)
        add_tone(tl, tr, 0.010, 329.63, 0.048, 0.080, "feltpiano", -0.12, attack_s=0.009)
        add_tone(tl, tr, 0.118, 261.63, 0.060, 0.108, "feltpiano", 0.06, attack_s=0.009)
        add_tone(tl, tr, 0.124, 196.00, 0.030, 0.105, "smoked", -0.04, attack_s=0.012)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    def feltpiano_request():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.08, 0.0019, -0.12)
        add_tap(dl, dr, 0.148, 0.09, 0.0018, 0.12)
        add_tone(tl, tr, 0.010, 261.63, 0.050, 0.078, "feltpiano", -0.12, attack_s=0.009)
        add_tone(tl, tr, 0.148, 392.00, 0.054, 0.104, "feltpiano", 0.12, attack_s=0.009)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    def feltpiano_attention():
        dl, dr, tl, tr = blank(0.58)
        add_tap(dl, dr, 0.010, 0.09, 0.0020, -0.08)
        add_tap(dl, dr, 0.168, 0.09, 0.0021, 0.08)
        add_tone(tl, tr, 0.010, 293.66, 0.054, 0.080, "feltpiano", -0.08, attack_s=0.009)
        add_tone(tl, tr, 0.168, 220.00, 0.060, 0.106, "feltpiano", 0.08, attack_s=0.009)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    cues["feltpiano-done"] = feltpiano_done()
    cues["feltpiano-request"] = feltpiano_request()
    cues["feltpiano-attention"] = feltpiano_attention()

    # 9. Warm Rhodes — mellow low-velocity vintage electric tine piano
    def rhodes_done():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.07, 0.0015, -0.10)
        add_tap(dl, dr, 0.112, 0.08, 0.0016, 0.10)
        add_tone(tl, tr, 0.010, 349.23, 0.046, 0.084, "rhodes", -0.14, attack_s=0.006, tremolo_hz=3.5)
        add_tone(tl, tr, 0.112, 261.63, 0.054, 0.108, "rhodes", 0.04, attack_s=0.006, tremolo_hz=3.5)
        add_tone(tl, tr, 0.118, 329.63, 0.036, 0.102, "rhodes", 0.18, attack_s=0.008, tremolo_hz=3.5)
        return finalize(dl, dr, tl, tr, refl_gain=0.05)

    def rhodes_request():
        dl, dr, tl, tr = blank(0.56)
        add_tap(dl, dr, 0.010, 0.07, 0.0015, -0.12)
        add_tap(dl, dr, 0.144, 0.08, 0.0014, 0.12)
        add_tone(tl, tr, 0.010, 293.66, 0.050, 0.078, "rhodes", -0.14, attack_s=0.006, tremolo_hz=3.5)
        add_tone(tl, tr, 0.144, 440.00, 0.054, 0.104, "rhodes", 0.14, attack_s=0.006, tremolo_hz=3.5)
        return finalize(dl, dr, tl, tr, refl_gain=0.05)

    def rhodes_attention():
        dl, dr, tl, tr = blank(0.58)
        add_tap(dl, dr, 0.010, 0.08, 0.0016, -0.08)
        add_tap(dl, dr, 0.164, 0.08, 0.0017, 0.08)
        add_tone(tl, tr, 0.010, 329.63, 0.052, 0.080, "rhodes", -0.10, attack_s=0.006, tremolo_hz=3.2)
        add_tone(tl, tr, 0.164, 261.63, 0.058, 0.106, "rhodes", 0.10, attack_s=0.006, tremolo_hz=3.2)
        return finalize(dl, dr, tl, tr, refl_gain=0.045)

    cues["rhodes-done"] = rhodes_done()
    cues["rhodes-request"] = rhodes_request()
    cues["rhodes-attention"] = rhodes_attention()

    # 10. Muted Keys — tight palm-muted acoustic piano keys
    def upright_done():
        dl, dr, tl, tr = blank(0.48)
        add_tap(dl, dr, 0.009, 0.11, 0.00088, -0.12)
        add_tap(dl, dr, 0.104, 0.12, 0.00095, 0.10)
        add_tone(tl, tr, 0.009, 392.00, 0.052, 0.054, "upright", -0.12, attack_s=0.004)
        add_tone(tl, tr, 0.104, 261.63, 0.066, 0.074, "upright", 0.10, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    def upright_request():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.009, 0.11, 0.00092, -0.12)
        add_tap(dl, dr, 0.136, 0.12, 0.00084, 0.12)
        add_tone(tl, tr, 0.009, 293.66, 0.054, 0.056, "upright", -0.12, attack_s=0.004)
        add_tone(tl, tr, 0.136, 440.00, 0.060, 0.072, "upright", 0.12, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    def upright_attention():
        dl, dr, tl, tr = blank(0.52)
        add_tap(dl, dr, 0.009, 0.12, 0.00098, -0.08)
        add_tap(dl, dr, 0.158, 0.12, 0.00105, 0.08)
        add_tone(tl, tr, 0.009, 349.23, 0.056, 0.058, "upright", -0.08, attack_s=0.004)
        add_tone(tl, tr, 0.158, 293.66, 0.064, 0.074, "upright", 0.08, attack_s=0.004)
        return finalize(dl, dr, tl, tr, refl_gain=0.035)

    cues["upright-done"] = upright_done()
    cues["upright-request"] = upright_request()
    cues["upright-attention"] = upright_attention()

    # 11. River Stone — smooth palm-damped mineral stone taps
    def pebble_done():
        dl, dr, tl, tr = blank(0.44)
        add_tap(dl, dr, 0.009, 0.15, 0.00072, -0.10)
        add_tap(dl, dr, 0.098, 0.17, 0.00092, 0.10)
        add_tone(tl, tr, 0.009, 445.0, 0.044, 0.028, "stone", -0.10, attack_s=0.0015)
        add_tone(tl, tr, 0.098, 355.0, 0.058, 0.044, "stone", 0.10, attack_s=0.0015)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def pebble_request():
        dl, dr, tl, tr = blank(0.48)
        add_tap(dl, dr, 0.009, 0.14, 0.00092, -0.12)
        add_tap(dl, dr, 0.144, 0.17, 0.00070, 0.12)
        add_tone(tl, tr, 0.009, 365.0, 0.048, 0.032, "stone", -0.12, attack_s=0.0015)
        add_tone(tl, tr, 0.144, 475.0, 0.056, 0.042, "stone", 0.12, attack_s=0.0015)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    def pebble_attention():
        dl, dr, tl, tr = blank(0.50)
        add_tap(dl, dr, 0.009, 0.16, 0.00105, -0.08)
        add_tap(dl, dr, 0.168, 0.16, 0.00118, 0.08)
        add_tone(tl, tr, 0.009, 385.0, 0.052, 0.034, "stone", -0.08, attack_s=0.0015)
        add_tone(tl, tr, 0.168, 305.0, 0.060, 0.046, "stone", 0.08, attack_s=0.0015)
        return finalize(dl, dr, tl, tr, refl_gain=0.03)

    cues["pebble-done"] = pebble_done()
    cues["pebble-request"] = pebble_request()
    cues["pebble-attention"] = pebble_attention()

    return cues


def write_wav(path: Path, frames):
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as wav:
        wav.setnchannels(2)
        wav.setsampwidth(2)
        wav.setframerate(RATE)
        wav.writeframes(
            b"".join(
                struct.pack("<hh", round(l * 32767), round(r * 32767))
                for l, r in frames
            )
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output-dir",
        type=Path,
        default=Path(__file__).resolve().parents[1] / "apps/zgx/sounds",
    )
    args = parser.parse_args()
    cues = build_all()
    for name, (frames, peak, rms) in cues.items():
        dest = args.output_dir / f"{name}.wav"
        write_wav(dest, frames)
        print(
            f"{name:20s}  {len(frames) / RATE:.2f}s  "
            f"peak={20 * math.log10(peak):5.1f} dBFS  "
            f"rms={20 * math.log10(rms):5.1f} dBFS"
        )


if __name__ == "__main__":
    main()
