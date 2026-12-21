# Rounded notification sounds

This contribution selects a compact four-cue product signature. It replaces the
existing completion and agent-question sounds, adds one shared attention cue for
run failures and durable connection outages, and preserves the Appshot capture cue
from the separate Appshots contribution.

- [`done.wav`](../../crates/ui/assets/sounds/done.wav): completion, settling
  rounded pair.
- [`request.wav`](../../crates/ui/assets/sounds/request.wav): agent question,
  rising rounded pair.
- [`attention.wav`](../../crates/ui/assets/sounds/attention.wav): failure or
  durable disconnection, restrained downward rounded pair.
- [`generate-notification-sounds.py`](../../scripts/generate-notification-sounds.py):
  reproduces the completion and question assets;
  `--variants-dir <directory>` also exports the two click-only alternatives.

Settings → Notifications has a master session-sounds switch, a **Sound style**
picker (12 muted styles), inline **Preview sound** buttons, and independent
toggles for completion, input required, and errors/disconnections. Appshot
capture keeps its independent **Capture sound** setting on the Appshots page.

## Selectable muted sound packs

Eleven additional muted packs (`33` cues) live alongside **Rounded** in
`apps/zgx/sounds/`, all calibrated to the same whisper-quiet, felt-damped
dynamic pocket (~`-19.4` to `-26 dBFS` peak, `-39.8` to `-42.4 dBFS` RMS,
`0.42–0.58s`):

- **Cielon Liquid** (`liquid-*.wav`): muted water-drop taps with soft, felt-damped notes.
- **Soft Marimba** (`marimba-*.wav`): warm yarn-mallet rosewood bars.
- **Thumb Piano** (`kalimba-*.wav`): hollow mahogany kalimba plucks.
- **Studio Woodblock** (`woodblock-*.wav`): dry hollow temple-block knocks.
- **Soft Hand Drum** (`handdrum-*.wav`): palm and fingertip taps on a warm skin head.
- **Brush Snare** (`brush-*.wav`): quiet jazz brush whispers on a coated drumhead.
- **Muted Toms** (`tom-*.wav`): felt-mallet studio toms.
- **Felt Piano** (`feltpiano-*.wav`): intimate wool-muffled upright piano.
- **Warm Rhodes** (`rhodes-*.wav`): mellow low-velocity vintage electric tine piano.
- **Muted Keys** (`upright-*.wav`): tight palm-muted acoustic piano keys.
- **River Stone** (`pebble-*.wav`): smooth palm-damped stone taps.

Regenerate all 11 packs with `python3 scripts/generate-sound-packs.py` (pure
Python stdlib, stereo 48 kHz 16-bit PCM, zero external samples).

## Additional auditions

[Ten additional variants](auditions/README.md) cover send, queue, upload ready,
completion, questions, attention, microphone on/off, reconnection and undo. Only
the attention audition is promoted to an application asset; the rest remain
references without triggers.

Earlier click-only alternatives: [completion](auditions/done-minimal.wav) and
[agent question](auditions/request-minimal.wav).

Run `python3 scripts/generate-sound-auditions.py --install-attention` to regenerate
the ten numbered WAVs, their manifest, and the selected attention asset. All
synthesis uses Python's standard library and original rounded pressure pulses,
with no external samples.
