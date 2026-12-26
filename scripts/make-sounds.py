#!/usr/bin/env python3
"""Creates the sounds of the lock screen in sounds/. Needs numpy and ffmpeg.

There are ten styles, which all go down while the screen locks, and up while it unlocks. Seven
are short and quiet:

- latch: the small clicks of a door latch
- notes: soft notes with a faint echo
- power: a low hum that switches off and on
- servo: a small motor that turns, and shuts with a clunk
- glass: glassy chimes in minor
- pulse: plucks of a muted synth bass
- hologram: a shimmering projection that collapses, and powers up

Three are long and loud:

- neon: wide analog synths in minor with a long echo
- hacked: a broken connection, with stuttering zaps and the chatter of data
- street: a growling, distorted bass

The hit at the end of the animation has to match LOCK_TIME and UNLOCK_TIME in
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


def ramp(points, length):
  """Like `glide`, but in even steps, which also allows zero."""
  shares, values = zip(*points)
  return np.interp(seconds(length) / length, shares, values)


def lowpass(signal, cutoff, damping, bandpass=False):
  low = band = 0.0
  result = np.empty(len(signal))
  step = np.sin(np.pi * np.minimum(cutoff, RATE / 6.5) / RATE)
  for i in range(len(signal)):
    # Two steps for each sample keep it stable.
    for _ in range(2):
      band += step[i] * (signal[i] - low - damping * band)
      low += step[i] * band
    result[i] = band if bandpass else low
  return result


def crush(signal, bits, hold):
  """Sounds like an old sampler: few levels, and only every few samples a new one."""
  held = signal[np.arange(len(signal)) // hold * hold]
  levels = 2 ** (bits - 1)
  return np.round(held * levels) / levels


def zap(frequency, ratio, index, second_ratio=None):
  """A tone whose frequency another one shakes, which sounds metallic."""
  angle = phase(frequency)
  shake = angle * ratio
  if second_ratio:
    shake = shake + 1.5 * np.sin(angle * second_ratio)
  return np.sin(angle + index * np.sin(shake))


def stutter(signal, at, piece, count, falloff=0.0):
  """Repeats a short piece, like a connection that hangs."""
  start, size = int(at * RATE), int(piece * RATE)
  part = fade(signal[start : start + size].copy(), 0.001, 0.003)
  signal = signal.copy()
  for turn in range(count):
    to = start + turn * size
    signal[to : to + size] = part[: len(signal[to : to + size])] * (1 - falloff * turn)
  return signal


def growl(frequency, cutoff, damping=0.35, drive=4):
  tone = saw(frequency * 0.993) + saw(frequency * 1.008, 2) + saw(frequency * 0.5, 1) * 0.8
  return np.tanh(lowpass(np.tanh(tone * 1.5), cutoff, damping) * drive)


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


def beep(frequency, count, speed):
  return decay(np.sign(np.sin(phase(np.full(count, frequency)))), speed)


def wobble(speeds, length):
  """Swings between 0 and 1, at speeds that change."""
  return 0.5 + 0.5 * np.sin(phase(ramp(speeds, length)) - 1.2)


def thump(start, end, length, speed):
  """Like `sub`, but soft."""
  frequency = end + (start - end) * np.exp(-seconds(length) * 40)
  return fade(decay(np.sin(phase(frequency)), speed), 0.002, 0.05)


def note(frequency, length, speed, brightness):
  """Brighter at the start, then almost a plain tone."""
  time = seconds(length)
  angle = 2 * np.pi * frequency * time
  tone = np.sin(angle + brightness * np.exp(-time * 22) * np.sin(2 * angle))
  return fade(decay(tone, speed), 0.004, 0.08)


def hum(pitch, cutoff):
  frequency = 55.0 * pitch
  return lowpass(saw(frequency * 0.998) + saw(frequency * 1.003, 1), cutoff, 0.8)


def motor(pitch, cutoff):
  """The whine of a small motor, with the teeth of its gears."""
  frequency = 92.0 * pitch
  whine = np.sin(phase(frequency * 6) + 0.9 * np.sin(phase(frequency)))
  teeth = lowpass(saw(frequency), cutoff, 0.6)
  return whine * 0.3 + teeth * (0.7 + 0.3 * np.sin(phase(frequency / 4)))


def chime(frequency, length, speed):
  """The tones above the first one are out of tune and end sooner, like those of glass."""
  time = seconds(length)
  tone = sum(
    share * np.sin(2 * np.pi * frequency * ratio * time) * np.exp(-time * speed * faster)
    for ratio, share, faster in ((1, 1, 1), (2.76, 0.35, 2), (5.4, 0.12, 4))
  )
  return fade(tone, 0.002, 0.08)


def pluck(frequency, length, brightness, speed):
  """A synth bass whose filter closes quickly."""
  time = seconds(length)
  steady = np.full(len(time), frequency)
  tone = saw(steady * 0.997) + saw(steady * 1.004, 2) + np.sin(phase(steady / 2))
  cutoff = 90 + brightness * np.exp(-time * 14)
  return fade(decay(np.tanh(lowpass(tone, cutoff, 0.45) * 0.9), speed), 0.004, 0.08)


def shimmer(pitch, detune):
  """The light of a hologram: an airy chord that swims, with the buzz of its scan lines."""
  time = np.arange(len(pitch)) / RATE
  tone = np.zeros(len(pitch))
  for index, (frequency, share) in enumerate(((220, 0.7), (330, 0.6), (523.3, 0.45), (987.8, 0.2))):
    swim = 1 + 0.003 * np.sin(2 * np.pi * (3.1 + index) * time + index)
    angle = phase(frequency * detune * pitch * swim)
    tone += share * np.sin(angle + 0.5 * np.sin(2 * angle))
  return tone * (0.8 + 0.2 * np.sin(2 * np.pi * 55 * time))


def flicker(gaps, length):
  """Dims the light in the gaps, given as (start, end) in seconds."""
  time = seconds(length)
  light = np.ones(len(time))
  for start, end in gaps:
    light[(time >= start) & (time < end)] = 0.08
  # Hard edges would click.
  return np.convolve(light, np.hanning(240) / np.hanning(240).sum(), "same")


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

  def noise(self, length):
    return self.random.standard_normal(int(length * RATE))

  def add_snap(self, at, length, gain, side=0.0):
    self.add(decay(crush(self.noise(length), 4, 3), 70), at, gain, side)

  def click(self, frequency, speed=260):
    noise = self.noise(0.03)
    return decay(lowpass(noise, np.full(len(noise), float(frequency)), 0.5, bandpass=True), speed)

  def air(self, points, length, attack, release):
    noise = self.noise(length)
    return fade(lowpass(noise, glide(points, length), 0.7, bandpass=True), attack, release)

  def add_note(self, frequency, at, gain):
    """With two duller echoes, one on each side."""
    for delay, share, side, brightness in (
      (0, 1, 0, 0.8),
      (0.17, 0.28, -0.6, 0.3),
      (0.34, 0.1, 0.6, 0.3),
    ):
      self.add(note(frequency, 0.7, 7, brightness), at + delay, 0.3 * gain * share, side)

  def add_growls(self, make, at, gain):
    """One on each side, slightly out of tune with each other."""
    for side in (-0.8, 0.8):
      self.add(make(), at, gain * 0.7, side)

  def chatter(self, length, lowest, highest, rate, density=0.7):
    """Tones like data on an old phone line."""
    result = np.zeros(int(length * RATE))
    size = int(RATE / rate)
    for start in range(0, len(result), size):
      if self.random.random() < density:
        count = int(size * self.random.uniform(0.35, 0.95))
        frequency = lowest * (highest / lowest) ** self.random.random()
        tone = np.sign(np.sin(phase(np.full(count, frequency))))
        room = len(result[start : start + count])
        result[start : start + count] += tone[:room] * self.random.uniform(0.4, 1)
    return crush(result, 5, 5)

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


def latch_lock():
  sound = Sound("latch-lock", 1.7)
  sound.add(sound.click(2600), 0, 0.6, -0.3)
  sound.add(sound.air([(0, 1500), (1, 350)], LOCK_HIT - 0.1, 0.35, 0.25), 0.05, 0.07)
  sound.add(sound.click(3200), LOCK_HIT - 0.09, 0.5, 0.25)
  sound.add(sound.click(1700, 150), LOCK_HIT, 0.55)
  sound.add(thump(120, 52, 0.35, 13), LOCK_HIT, 0.75)
  sound.save(0.1, 9, 0.4)


def latch_unlock():
  sound = Sound("latch-unlock", 1.2)
  sound.add(sound.click(1700, 150), 0, 0.45)
  sound.add(thump(95, 60, 0.2, 20), 0, 0.4)
  sound.add(sound.click(3200), 0.08, 0.5, -0.25)
  sound.add(sound.air([(0, 400), (1, 2200)], UNLOCK_HIT - 0.05, 0.3, 0.12), 0.05, 0.07)
  sound.add(sound.click(2800), UNLOCK_HIT, 0.5, 0.2)
  sound.add(thump(110, 70, 0.22, 18), UNLOCK_HIT, 0.35)
  sound.save(0.1, 9, 0.45)


def notes_lock():
  sound = Sound("notes-lock", 2.1)
  sound.add_note(587.3, 0, 0.8)
  sound.add_note(293.7, LOCK_HIT, 1)
  sound.add(sound.click(2400), 0, 0.12)
  sound.add(thump(90, 55, 0.4, 11), LOCK_HIT, 0.45)
  sound.save(0.16, 5, 0.32)


def notes_unlock():
  sound = Sound("notes-unlock", 1.7)
  sound.add_note(293.7, 0, 0.8)
  sound.add_note(440, UNLOCK_HIT * 0.5, 0.7)
  sound.add_note(587.3, UNLOCK_HIT, 1)
  sound.add(sound.click(2400), 0, 0.12)
  sound.add(thump(80, 60, 0.4, 11), UNLOCK_HIT, 0.45)
  sound.save(0.16, 5, 0.32)


def power_lock():
  sound = Sound("power-lock", 1.6)
  length = LOCK_HIT + 0.03
  tone = hum(
    glide([(0, 2), (0.5, 1.7), (1, 0.75)], length),
    glide([(0, 420), (0.4, 600), (1, 90)], length),
  )
  sound.add(fade(tone, 0.12, 0.05), 0, 0.2)
  sound.add(sound.click(1900, 170), LOCK_HIT, 0.32)
  sound.add(thump(100, 48, 0.4, 11), LOCK_HIT, 0.65)
  sound.save(0.12, 7, 0.38)


def power_unlock():
  sound = Sound("power-unlock", 1.5)
  sound.add(sound.click(2300, 200), 0, 0.25)
  # Goes on for a moment, and fades away.
  length = UNLOCK_HIT + 0.5
  tone = hum(
    glide([(0, 0.75), (0.5, 1.7), (1, 2)], length),
    glide([(0, 90), (0.55, 900), (1, 130)], length),
  )
  sound.add(fade(tone, 0.05, 0.45), 0, 0.2)
  sound.add(sound.click(2800), UNLOCK_HIT, 0.25)
  sound.save(0.12, 7, 0.24)


def servo_lock():
  sound = Sound("servo-lock", 1.6)
  length = LOCK_HIT - 0.12
  tone = motor(
    glide([(0, 0.6), (0.15, 1.5), (0.75, 1.35), (1, 0.5)], length),
    glide([(0, 500), (0.3, 1100), (1, 300)], length),
  )
  sound.add(sound.click(2200, 200), 0, 0.4, -0.2)
  sound.add(fade(tone, 0.05, 0.06), 0.03, 0.13)
  # A short pause, before the bolt falls into place.
  sound.add(sound.click(1500, 130), LOCK_HIT, 0.6)
  sound.add(sound.click(2900), LOCK_HIT + 0.045, 0.3, 0.3)
  sound.add(thump(130, 50, 0.4, 11), LOCK_HIT, 0.75)
  sound.save(0.12, 8, 0.4)


def servo_unlock():
  sound = Sound("servo-unlock", 1.2)
  sound.add(sound.click(1500, 130), 0, 0.5)
  sound.add(thump(100, 58, 0.25, 16), 0, 0.45)
  length = UNLOCK_HIT - 0.06
  tone = motor(
    glide([(0, 0.5), (0.3, 1.2), (1, 1.9)], length),
    glide([(0, 300), (1, 1500)], length),
  )
  sound.add(fade(tone, 0.05, 0.05), 0.05, 0.12)
  sound.add(sound.click(2700, 200), UNLOCK_HIT, 0.5, 0.2)
  sound.add(thump(120, 70, 0.25, 16), UNLOCK_HIT, 0.4)
  sound.save(0.12, 8, 0.36)


def glass_lock():
  sound = Sound("glass-lock", 2.3)
  for step, frequency in enumerate((1318.5, 1046.5, 880, 659.3)):
    at = LOCK_HIT * 0.17 * step
    sound.add(chime(frequency, 0.9, 7), at, 0.12, (-1) ** step * 0.5)
  for frequency, side in ((440, -0.3), (523.3, 0.3)):
    sound.add(chime(frequency, 1.2, 4.5), LOCK_HIT, 0.17, side)
  sound.add(thump(95, 55, 0.5, 9), LOCK_HIT, 0.5)
  sound.save(0.3, 4, 0.32)


def glass_unlock():
  sound = Sound("glass-unlock", 1.9)
  for step, frequency in enumerate((659.3, 880, 1046.5)):
    at = UNLOCK_HIT * 0.3 * step
    sound.add(chime(frequency, 0.8, 8), at, 0.12, (-1) ** step * 0.5)
  for frequency, side in ((880, -0.3), (1318.5, 0.3)):
    sound.add(chime(frequency, 1.1, 5), UNLOCK_HIT, 0.14, side)
  sound.add(thump(85, 60, 0.35, 12), UNLOCK_HIT, 0.35)
  sound.save(0.3, 4, 0.3)


def pulse_lock():
  sound = Sound("pulse-lock", 2.1)
  for step, frequency in enumerate((110, 110, 98, 87.3)):
    at = LOCK_HIT * 0.25 * step
    sound.add(pluck(frequency, 0.3, 1500 - 300 * step, 9), at, 0.3, (-1) ** step * 0.25)
  sound.add(pluck(55, 0.9, 2200, 4.5), LOCK_HIT, 0.5)
  for echo, side in ((1, -0.6), (2, 0.6)):
    at = LOCK_HIT + 0.255 * echo
    sound.add(pluck(110, 0.3, 700, 9), at, 0.16 / echo, side)
  sound.save(0.14, 6, 0.38)


def pulse_unlock():
  sound = Sound("pulse-unlock", 1.6)
  for step, frequency in enumerate((55, 82.4, 98)):
    at = UNLOCK_HIT / 3 * step
    sound.add(pluck(frequency, 0.3, 900 + 500 * step, 9), at, 0.3, (-1) ** step * 0.25)
  for frequency, side in ((110, 0), (164.8, -0.5), (261.6, 0.5)):
    sound.add(pluck(frequency, 0.8, 2600, 5), UNLOCK_HIT, 0.24, side)
  sound.save(0.16, 6, 0.34)


def hologram_lock():
  sound = Sound("hologram-lock", 1.9)
  length = LOCK_HIT
  # Sinks slowly at first, and then collapses.
  pitch = glide([(0, 1), (0.45, 0.94), (0.8, 0.62), (1, 0.16)], length)
  light = flicker(((0.2, 0.235), (0.42, 0.45), (0.48, 0.53), (0.7, 0.72), (0.75, 0.79)), length)
  for detune, side in ((0.996, -0.7), (1.004, 0.7)):
    sound.add(fade(shimmer(pitch, detune) * light, 0.06, 0.03), 0, 0.13, side)
  # The picture shrinks to a line.
  line = glide([(0, 3200), (1, 160)], 0.22)
  sound.add(fade(np.sin(phase(line)), 0.08, 0.01), LOCK_HIT - 0.22, 0.07)
  sound.add(sound.click(2000, 160), LOCK_HIT, 0.35)
  sound.add(thump(140, 46, 0.5, 9), LOCK_HIT, 0.7)
  # The last light fades.
  rest = seconds(0.5)
  sound.add(shimmer(np.full(len(rest), 0.5), 1) * np.exp(-rest * 11), LOCK_HIT, 0.07)
  sound.save(0.2, 5, 0.36)


def hologram_unlock():
  sound = Sound("hologram-unlock", 1.8)
  sound.add(sound.click(2000, 160), 0, 0.4)
  sound.add(thump(80, 52, 0.3, 13), 0, 0.4)
  # Goes on after the picture is there, and fades away.
  length = UNLOCK_HIT + 0.75
  hit = UNLOCK_HIT / length
  pitch = glide([(0, 0.25), (hit * 0.6, 0.75), (hit, 1), (1, 1)], length)
  light = flicker(((0.09, 0.14), (0.18, 0.25), (0.3, 0.33), (0.42, 0.44)), length)
  strength = ramp([(0, 0.35), (hit, 1), (1, 0.25)], length)
  for detune, side in ((0.996, -0.7), (1.004, 0.7)):
    tone = shimmer(pitch, detune) * light * strength
    sound.add(fade(tone, 0.03, 0.6), 0, 0.13, side)
  line = glide([(0, 200), (1, 2600)], 0.25)
  sound.add(fade(np.sin(phase(line)), 0.12, 0.02), UNLOCK_HIT - 0.25, 0.05)
  sound.add(chime(1318.5, 0.8, 7), UNLOCK_HIT, 0.1)
  sound.add(thump(100, 60, 0.35, 12), UNLOCK_HIT, 0.4)
  sound.save(0.22, 5, 0.32)


def neon_lock():
  sound = Sound("neon-lock", 2.9)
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


def neon_unlock():
  sound = Sound("neon-unlock", 2.5)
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


def hacked_lock():
  sound = Sound("hacked-lock", 1.9)
  length = LOCK_HIT
  tone = zap(
    glide([(0, 1400), (0.5, 260), (1, 48)], length),
    1.41,
    ramp([(0, 1), (0.6, 7), (1, 3)], length),
    0.5,
  )
  tone = stutter(crush(tone, 5, 6), 0.22, 0.045, 4)
  tone = stutter(tone, 0.52, 0.028, 6, 0.05)
  # The connection is gone for a moment.
  time = seconds(length)
  tone[(time > 0.44) & (time < 0.48)] = 0
  sound.add(fade(tone, 0.004, 0.02), 0, 0.34)
  sound.add(sound.chatter(0.8, 900, 5200, 34), 0.1, 0.085, -0.7)
  sound.add(sound.chatter(0.8, 700, 4200, 27), 0.12, 0.085, 0.7)
  # Faster and faster, until it shuts.
  for step, at in enumerate((0.70, 0.78, 0.84, 0.885, 0.92, 0.945, 0.965, 0.98)):
    sound.add(beep(330.0 * 1.06**-step, 900, 180), at, 0.16, (-1) ** step * 0.5)
  sound.add(sub(190, 41, 0.75, 5.5), LOCK_HIT, 0.8)
  sound.add_snap(LOCK_HIT, 0.05, 0.5)
  time = seconds(0.6)
  slam = zap(np.full(len(time), 82.4), 2.76, 7 * np.exp(-time * 9), 0.5)
  sound.add(crush(decay(slam, 7), 6, 4), LOCK_HIT, 0.36)
  rest = decay(sound.chatter(0.35, 1200, 6000, 40, 0.45), 7)
  sound.add(rest, LOCK_HIT + 0.12, 0.07, 0.5)
  sound.add(rest, LOCK_HIT + 0.22, 0.04, -0.6)
  sound.save(0.22, 7)


def hacked_unlock():
  sound = Sound("hacked-unlock", 1.4)
  length = UNLOCK_HIT
  tone = zap(
    glide([(0, 55), (0.6, 420), (1, 2300)], length),
    1.41,
    ramp([(0, 5), (0.7, 6), (1, 1)], length),
    0.5,
  )
  tone = stutter(crush(tone, 5, 5), 0.16, 0.05, 3)
  tone = stutter(tone, 0.40, 0.026, 5)
  sound.add(fade(tone, 0.004, 0.006), 0, 0.32)
  sound.add_snap(0, 0.03, 0.35)
  sound.add(sound.chatter(0.6, 900, 6000, 38), 0.03, 0.08, -0.7)
  sound.add(sound.chatter(0.6, 800, 5000, 31), 0.03, 0.08, 0.7)
  sound.add(sub(170, 55, 0.45, 8), UNLOCK_HIT, 0.7)
  sound.add_snap(UNLOCK_HIT, 0.05, 0.42)
  time = seconds(0.7)
  for index, note in enumerate((220, 261.6, 329.6, 493.9)):
    tone = zap(np.full(len(time), note), 2, 3.5 * np.exp(-time * 12))
    at = UNLOCK_HIT + 0.012 * index
    sound.add(crush(decay(tone, 6.5), 7, 3), at, 0.15, (index - 1.5) / 2)
  for step in range(3):
    at = UNLOCK_HIT + 0.13 + 0.075 * step
    sound.add(beep(1318.5, 1100, 130), at, 0.08 / (step + 1), (-1) ** step * 0.7)
  sound.save(0.25, 6.5)


def street_lock():
  sound = Sound("street-lock", 2.1)
  length = LOCK_HIT
  # Three notes, each lower than the one before.
  bass = glide(
    [(0, 110), (0.25, 110), (0.3, 82.4), (0.62, 82.4), (0.68, 65.4), (1, 43)], length
  )
  swing = wobble([(0, 5), (0.5, 11), (1, 26)], length)
  cutoff = 180 + 2300 * swing**2 * ramp([(0, 1), (1, 0.55)], length)
  sound.add_growls(
    lambda: fade(growl(bass * sound.random.uniform(0.997, 1.003), cutoff), 0.006, 0.015),
    0,
    0.33,
  )
  # The part that sounds as if it talks.
  bright = growl(bass, np.full(len(bass), 5000.0), drive=2)
  voice = fade(lowpass(bright, 600 + 1500 * swing, 0.12, bandpass=True), 0.01, 0.02)
  sound.add(np.tanh(voice * 2), 0, 0.13)
  air = lowpass(sound.noise(length), glide([(0, 6000), (1, 400)], length), 0.3, bandpass=True)
  sound.add(crush(np.tanh(fade(air, 0.2, 0.01) * 0.6), 6, 4), 0, 0.1)
  for step, share in enumerate((0.3, 0.63)):
    sound.add_snap(length * share, 0.06, 0.28, (-1) ** step * 0.4)
  sound.add(sub(220, 41.2, 0.9, 4.2), LOCK_HIT, 0.85)
  sound.add_snap(LOCK_HIT, 0.08, 0.6)
  time = seconds(1.0)
  cutoff_after = 200 + 3800 * np.exp(-time * 9)
  sound.add_growls(
    lambda: decay(
      growl(np.full(len(time), 41.2 * sound.random.uniform(0.996, 1.004)), cutoff_after), 4.5
    ),
    LOCK_HIT,
    0.34,
  )
  time_metal = seconds(0.8)
  metal = zap(np.full(len(time_metal), 311.0), 3.53, 5 * np.exp(-time_metal * 7))
  sound.add(decay(metal, 7), LOCK_HIT, 0.13, 0.3)
  sound.save(0.16, 6)


def street_unlock():
  sound = Sound("street-unlock", 1.6)
  length = UNLOCK_HIT
  bass = glide([(0, 41.2), (0.35, 55), (0.4, 82.4), (0.7, 110), (1, 165)], length)
  swing = wobble([(0, 8), (1, 30)], length)
  cutoff = 250 + 4600 * swing * ramp([(0, 0.2), (1, 1)], length)
  sound.add_growls(
    lambda: fade(growl(bass * sound.random.uniform(0.997, 1.003), cutoff), 0.01, 0.008),
    0,
    0.32,
  )
  air = lowpass(sound.noise(length), glide([(0, 500), (1, 7000)], length), 0.3, bandpass=True)
  air = fade(air * ramp([(0, 0.1), (1, 1)], length), 0.02, 0.004)
  sound.add(crush(np.tanh(air * 0.7), 6, 3), 0, 0.16)
  sound.add_snap(0, 0.04, 0.35)
  sound.add(sub(200, 55, 0.6, 6), UNLOCK_HIT, 0.75)
  sound.add_snap(UNLOCK_HIT, 0.08, 0.5)
  time = seconds(0.8)
  cutoff = 400 + 5200 * np.exp(-time * 8)
  for index, note in enumerate((110, 164.8, 220, 261.6)):
    tone = growl(np.full(len(time), note), cutoff, drive=2.5)
    sound.add(decay(tone, 5.5), UNLOCK_HIT, 0.13, (index - 1.5) / 1.8)
  sound.save(0.2, 6)


if __name__ == "__main__":
  latch_lock()
  latch_unlock()
  notes_lock()
  notes_unlock()
  power_lock()
  power_unlock()
  servo_lock()
  servo_unlock()
  glass_lock()
  glass_unlock()
  pulse_lock()
  pulse_unlock()
  hologram_lock()
  hologram_unlock()
  neon_lock()
  neon_unlock()
  hacked_lock()
  hacked_unlock()
  street_lock()
  street_unlock()
