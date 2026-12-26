#!/usr/bin/env python3
"""Creates the sounds of the lock screen in sounds/. Needs numpy and ffmpeg.

The times match the animation: LOCK_TIME and UNLOCK_TIME in src/lock_scene.rs.
"""

import subprocess
from pathlib import Path

import numpy as np

RATE = 48000
LOCK_TIME = 1.1
UNLOCK_TIME = 0.65
FOLDER = Path(__file__).resolve().parent.parent / "sounds"
# The same numbers each time, so that the files only change with this script.
random = np.random.default_rng(2077)


def seconds(length):
  return np.arange(int(length * RATE)) / RATE


def sweep(start, end, length, bend=1.0):
  """The phase of a tone that moves from one frequency to the other."""
  position = (seconds(length) / length) ** bend
  return 2 * np.pi * np.cumsum(start * (end / start) ** position) / RATE


def saw(phase, brightness=14):
  """A saw without the harmonics that would sound harsh."""
  return sum(np.sin(phase * n) / n * np.exp(-n / brightness) for n in range(1, 40))


def filtered_noise(centers, width, length):
  """Noise around a frequency that moves through all centers."""
  count = int(length * RATE)
  noise = random.standard_normal(count)
  frequencies = np.interp(np.linspace(0, 1, count), np.linspace(0, 1, len(centers)), centers)
  low = band = 0.0
  result = np.empty(count)
  for i in range(count):
    f = 2 * np.sin(np.pi * min(frequencies[i], RATE / 7) / RATE)
    high = noise[i] - low - width * band
    band += f * high
    low += f * band
    result[i] = band
  return result / np.max(np.abs(result))


def fade(signal, attack, release):
  time = np.arange(len(signal)) / RATE
  left = (len(signal) - 1) / RATE - time
  return signal * np.clip(time / attack, 0, 1) * np.clip(left / release, 0, 1) ** 2


def metal(base, length, decay):
  """Struck metal: partials that do not belong to one tone."""
  time = seconds(length)
  partials = [(1, 1), (1.51, 0.7), (2.27, 0.55), (3.43, 0.4), (4.91, 0.28), (6.77, 0.18)]
  return sum(
    gain * np.sin(2 * np.pi * base * ratio * time) * np.exp(-time * decay * ratio**0.6)
    for ratio, gain in partials
  )


def thud(start, end, length):
  time = seconds(length)
  return np.sin(sweep(start, end, length, 0.35)) * np.exp(-time * 7)


def blip(frequency, length=0.028):
  square = np.tanh(3 * np.sin(2 * np.pi * frequency * seconds(length)))
  return fade(square, 0.001, length * 0.8)


class Mix:
  def __init__(self, length):
    self.channels = np.zeros((2, int(length * RATE)))

  def add(self, signal, at, gain, side=0.0):
    """The side is from -1 (left) to 1 (right)."""
    start = int(at * RATE)
    signal = signal[: self.channels.shape[1] - start]
    angle = (side + 1) * np.pi / 4
    for channel, share in enumerate((np.cos(angle), np.sin(angle))):
      self.channels[channel, start : start + len(signal)] += signal * gain * share

  def save(self, name, room, peak=0.6):
    """Adds the echo of a room and writes the file."""
    count = int(1.1 * RATE)
    time = np.arange(count) / RATE
    size = self.channels.shape[1]
    result = np.empty_like(self.channels)
    for channel in range(2):
      echo = random.standard_normal(count) * np.exp(-time * 5.5)
      # The walls swallow high tones.
      echo = np.convolve(echo, np.hanning(14) / 7, "same")
      echo[: int(0.012 * RATE)] = 0
      echo /= np.sqrt(np.sum(echo**2))
      points = size + count
      wet = np.fft.irfft(
        np.fft.rfft(self.channels[channel], points) * np.fft.rfft(echo, points), points
      )
      result[channel] = self.channels[channel] + room * wet[:size]
    result = np.tanh(result * 1.2)
    # Rumble that only strains small speakers.
    spectrum = np.fft.rfft(result)
    frequencies = np.fft.rfftfreq(size, 1 / RATE)
    result = np.fft.irfft(spectrum * np.clip((frequencies - 18) / 14, 0, 1), size)
    result = np.array([fade(channel, 0.002, 0.45) for channel in result])
    result *= peak / np.max(np.abs(result))
    samples = (result.T * 32767).astype("<i2").tobytes()
    FOLDER.mkdir(exist_ok=True)
    subprocess.run(
      ["ffmpeg", "-v", "error", "-y", "-f", "s16le", "-ar", str(RATE), "-ac", "2", "-i", "-"]
      + ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
      + ["-compression_level", "12", str(FOLDER / name)],
      input=samples,
      check=True,
    )


def lock():
  mix = Mix(2.1)
  # The desktop tilts: the power goes down.
  for detune, side in ((0.993, -0.7), (1.0, 0.0), (1.008, 0.7)):
    tone = saw(sweep(330 * detune, 41 * detune, LOCK_TIME * 0.93, 1.3))
    mix.add(fade(tone, 0.03, 0.12), 0, 0.13, side)
  air = filtered_noise([500, 3800, 1700, 240], 0.5, LOCK_TIME)
  mix.add(fade(air, 0.25, 0.3), 0, 0.13, -0.3)
  mix.add(fade(np.roll(air, 700), 0.25, 0.3), 0, 0.13, 0.3)
  # The layers come apart, one after the other.
  for step, frequency in enumerate((1975, 1480, 1109, 880, 659)):
    at = LOCK_TIME * (0.24 + 0.115 * step)
    side = -0.6 if step % 2 else 0.6
    mix.add(blip(frequency), at, 0.1, side)
    mix.add(blip(frequency * 1.5), at + 0.035, 0.055, -side)
  # The bolt.
  end = LOCK_TIME * 0.93
  click = fade(filtered_noise([5200, 2600], 0.6, 0.03), 0.0005, 0.025)
  mix.add(click, end - 0.055, 0.45, -0.2)
  mix.add(click, end, 0.8, 0.1)
  mix.add(thud(150, 43, 0.8), end, 1.15)
  mix.add(metal(311, 0.9, 7), end, 0.17, 0.25)
  mix.add(metal(208, 0.9, 6), end + 0.004, 0.17, -0.25)
  mix.save("lock.flac", 0.3)


def unlock():
  mix = Mix(1.7)
  mix.add(fade(filtered_noise([4200, 2400], 0.6, 0.025), 0.0005, 0.02), 0, 0.5)
  mix.add(metal(415, 0.35, 16), 0, 0.09)
  # The layers return: the power comes back.
  for detune, side in ((0.993, -0.7), (1.0, 0.0), (1.008, 0.7)):
    tone = saw(sweep(55 * detune, 440 * detune, UNLOCK_TIME, 1.4))
    mix.add(fade(tone, 0.05, 0.05), 0, 0.1, side)
  air = filtered_noise([300, 1400, 6200], 0.5, UNLOCK_TIME)
  air *= np.linspace(0.1, 1, len(air)) ** 2
  mix.add(fade(air, 0.05, 0.03), 0, 0.24)
  for step, frequency in enumerate((659, 880, 1109, 1480, 1975)):
    side = 0.6 if step % 2 else -0.6
    mix.add(blip(frequency, 0.035), UNLOCK_TIME * (0.14 + 0.165 * step), 0.1, side)
  # The desktop is back.
  time = seconds(0.95)
  for index, frequency in enumerate((220, 329.6, 440, 554.4, 830.6)):
    phase = 2 * np.pi * frequency * time
    tone = np.sin(phase + 1.6 * np.exp(-time * 9) * np.sin(2 * phase)) * np.exp(-time * 5)
    mix.add(fade(tone, 0.004, 0.3), UNLOCK_TIME, 0.24, (index - 2) / 3)
  mix.add(thud(120, 55, 0.4), UNLOCK_TIME, 0.6)
  mix.save("unlock.flac", 0.35)


if __name__ == "__main__":
  lock()
  unlock()
