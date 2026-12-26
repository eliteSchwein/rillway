#!/usr/bin/env python3
"""Creates the sounds of the lock screen in sounds/. Needs numpy and ffmpeg.

Wide analog synths in minor with a long echo: they sink while the screen locks, and rise while
it unlocks. The chord at the end of the animation has to match LOCK_TIME and UNLOCK_TIME in
src/lock_scene.rs.
"""

import subprocess
from pathlib import Path

import numpy as np

RATE = 48000
# A bit before the end, when the last layer arrives.
LOCK_HIT = 1.02
UNLOCK_HIT = 0.65
FOLDER = Path(__file__).resolve().parent.parent / "sounds"
# Slightly out of tune with each other, which makes the synths wide.
DETUNED = (0.993, 1.008)


def seconds(length):
  return np.arange(int(length * RATE)) / RATE


def glide(points, length):
  """Moves through frequencies or factors, given as (share of the length, value)."""
  shares, values = zip(*points)
  return np.exp(np.interp(seconds(length) / length, shares, np.log(values)))


def phase(frequency):
  return 2 * np.pi * np.cumsum(frequency) / RATE


def saw(frequency, start=0.0):
  """Leaves out the harmonics that are too high for the sample rate."""
  angle = phase(frequency) + start
  result = np.zeros(len(frequency))
  for harmonic in range(1, 70):
    fits = harmonic * frequency < 17000
    if not fits.any():
      break
    result += np.sin(angle * harmonic) / harmonic * fits
  return result * 0.6


def lowpass(signal, cutoff, damping):
  low = band = 0.0
  result = np.empty(len(signal))
  step = np.sin(np.pi * np.minimum(cutoff, RATE / 6.5) / RATE)
  for i in range(len(signal)):
    # Two steps for each sample keep it stable.
    for _ in range(2):
      band += step[i] * (signal[i] - low - damping * band)
      low += step[i] * band
    result[i] = low
  return result


def fade(signal, attack, release):
  time = np.arange(len(signal)) / RATE
  return signal * np.clip(time / attack, 0, 1) * np.clip((time[-1] - time) / release, 0, 1)


def decay(signal, speed):
  return signal * np.exp(-np.arange(len(signal)) / RATE * speed)


def sub(start, end, length, speed):
  """The weight of the hit: a low tone that drops quickly."""
  frequency = end + (start - end) * np.exp(-seconds(length) * 28)
  return np.tanh(decay(np.sin(phase(frequency)), speed) * 1.8)


def tick(frequency):
  return decay(np.sin(phase(np.full(1400, frequency))), 150)


class Sound:
  def __init__(self, name, length):
    self.name = name
    self.channels = np.zeros((2, int(length * RATE)))
    # The same numbers each time, so that the files only change with this script.
    self.random = np.random.default_rng(2077)

  def add(self, signal, at, gain, side=0.0):
    """The side is from -1 (left) to 1 (right)."""
    start = int(at * RATE)
    signal = signal[: self.channels.shape[1] - start]
    angle = (side + 1) * np.pi / 4
    for channel, share in enumerate((np.cos(angle), np.sin(angle))):
      self.channels[channel, start : start + len(signal)] += signal * gain * share * 1.41

  def add_pad(self, notes, bend, cutoff, attack, release):
    """The chord during the animation."""
    for index, note in enumerate(notes):
      tone = sum(saw(note * detune * bend, index) for detune in DETUNED)
      tone = fade(np.tanh(lowpass(tone, cutoff, 0.5)), attack, release)
      self.add(tone, 0, 0.12, (index - 1.5) / 1.7)

  def add_brass(self, notes, at, gain, length, cutoff, attack, speed):
    """The chord at the end."""
    time = seconds(length)
    vibrato = 1 + 0.004 * np.sin(2 * np.pi * 5.2 * time)
    for index, note in enumerate(notes):
      tone = sum(
        saw(np.full(len(time), note * detune) * vibrato, self.random.uniform(0, 6))
        for detune in (0.994, 1.0, 1.007)
      )
      tone = fade(np.tanh(lowpass(tone, cutoff, 0.55) * 1.1), attack, 0.3)
      tone *= np.exp(-np.clip(time - attack, 0, None) * speed)
      self.add(tone, at, gain, (index - 2) / 2.4)

  def add_snap(self, at, length, gain):
    """Coarse noise, like from an old sampler."""
    noise = self.random.standard_normal(int(length * RATE))
    held = noise[np.arange(len(noise)) // 3 * 3]
    self.add(decay(np.round(held * 8) / 8, 70), at, gain)

  def save(self, room, speed, peak=0.62):
    """Adds the echo of a large room and writes the file."""
    count = int(1.8 * RATE)
    size = self.channels.shape[1]
    points = size + count
    frequencies = np.fft.rfftfreq(size, 1 / RATE)
    result = []
    for dry in self.channels:
      echo = decay(self.random.standard_normal(count), speed)
      # The walls swallow high tones.
      echo = np.convolve(echo, np.hanning(10) / 5, "same")
      echo[: int(0.018 * RATE)] = 0
      echo /= np.sqrt((echo**2).sum())
      wet = np.fft.irfft(np.fft.rfft(dry, points) * np.fft.rfft(echo, points), points)[:size]
      # Low tones would turn to mud in there.
      wet = np.fft.irfft(np.fft.rfft(wet) * np.clip((frequencies - 150) / 200, 0, 1), size)
      mixed = np.tanh((dry + room * wet) * 1.3)
      # Rumble that nobody hears only strains small speakers.
      mixed = np.fft.irfft(np.fft.rfft(mixed) * np.clip((frequencies - 22) / 14, 0, 1), size)
      result.append(fade(mixed, 0.001, 0.35))
    result = np.array(result)
    result *= peak / np.abs(result).max()
    FOLDER.mkdir(exist_ok=True)
    subprocess.run(
      ["ffmpeg", "-v", "error", "-y", "-f", "s16le", "-ar", str(RATE), "-ac", "2", "-i", "-"]
      + ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
      + ["-compression_level", "12", str(FOLDER / f"{self.name}.flac")],
      input=(result.T * 32767).astype("<i2").tobytes(),
      check=True,
    )


def lock():
  sound = Sound("lock", 2.9)
  # A minor seventh that sinks by an octave while it gets darker.
  sound.add_pad(
    (220, 261.6, 329.6, 392),
    glide([(0, 1), (0.6, 0.84), (1, 0.5)], LOCK_HIT),
    glide([(0, 700), (0.35, 3600), (1, 220)], LOCK_HIT),
    attack=0.05,
    release=0.05,
  )
  # The layers come apart.
  for step in range(9):
    pitch = 2637.0 * (1 if step % 2 else 0.75)
    sound.add(tick(pitch), 0.18 + 0.085 * step, 0.05, np.sin(step * 2.1) * 0.9)
  length = 1.8
  cutoff = 180 + 2600 * np.exp(-seconds(length) * 3.2)
  sound.add_brass((55, 82.4, 110, 130.8, 196), LOCK_HIT, 0.14, length, cutoff, 0.012, 1.7)
  sound.add(sub(140, 55, 1.2, 3), LOCK_HIT, 0.6)
  sound.add_snap(LOCK_HIT, 0.05, 0.22)
  sound.save(0.42, 3)


def unlock():
  sound = Sound("unlock", 2.5)
  sound.add_pad(
    (220, 329.6, 392, 493.9),
    glide([(0, 0.5), (0.7, 0.89), (1, 1)], UNLOCK_HIT),
    glide([(0, 200), (1, 5200)], UNLOCK_HIT),
    attack=0.08,
    release=0.01,
  )
  for step in range(6):
    sound.add(tick(1760.0 * 1.122**step), 0.08 + 0.085 * step, 0.05, np.sin(step * 2.1) * 0.9)
  length = 1.75
  cutoff = 250 + 4800 * np.exp(-seconds(length) * 3.4)
  sound.add_brass((110, 164.8, 261.6, 329.6, 493.9), UNLOCK_HIT, 0.13, length, cutoff, 0.01, 2.2)
  sound.add(sub(130, 55, 0.8, 4.5), UNLOCK_HIT, 0.5)
  sound.add_snap(UNLOCK_HIT, 0.04, 0.2)
  sound.save(0.45, 3.2)


if __name__ == "__main__":
  lock()
  unlock()
