# SpatialHub

*[Version française](README.fr.md)*

Spatial sound (virtual 7.1 surround) for **all of Windows' audio**, on headphones or speakers,
with simple settings: three presets, three sliders and an automatic mode.

```
Games, movies, music ──► CABLE Input (VB-Audio, 7.1) ──► SpatialHub ──► your headphones / speakers
                          (Windows default output)         HRTF + virtual room
```

## Installation (once)

1. **Install VB-Audio Virtual Cable** (free) from the official site:
   <https://vb-audio.com/Cable/>. Unzip the archive, run `VBCABLE_Setup_x64.exe` as
   administrator, then **restart the PC**.
2. **Switch the cable to 7.1**: Windows key, type `mmsys.cpl` › *Playback* tab ›
   *CABLE Input* › *Configure* › **7.1 Surround** › Next until the end.
   (Without this step everything still works, but the input stays stereo.)
   In *Properties* › *Advanced*, also pick **48000 Hz**: 192 kHz works, but needs about
   8 times more processing for a result that sounds the same.
3. **Send Windows' sound into the cable**: Settings › System › Sound › Output ›
   **CABLE Input**.
4. **Download SpatialHub**: get `spatialhub.exe` from the latest version on the
   [Releases](https://github.com/Mycate39/SpatialHub/releases) page and run it (Windows 10/11,
   64-bit). Windows SmartScreen may warn on first launch (the exe isn't signed):
   *More info* › *Run anyway*.

   Or **build it yourself** (with [Rust](https://rustup.rs)):
   ```powershell
   cargo build --release
   ```
   ```powershell
   .\target\release\spatialhub.exe
   ```
   The executable is standalone: you can copy `target\release\spatialhub.exe` anywhere.

SpatialHub picks your real output by itself (headphones first) and shows it in the window.

> ⚠️ When SpatialHub is closed, Windows still sends its sound into the cable: you hear nothing.
> Start SpatialHub again, or set your real output back as default in the sound settings.
> Tick "Start SpatialHub with Windows" (*Advanced* section) to stop worrying about it.

## Usage

- **Language**: the interface is in French if Windows is in French, in English otherwise.
- **Starts in the background**: SpatialHub launches without a window, only its icon near the
  clock. Launching it again (Start menu) while it runs opens the window.
- **Icon near the clock**: left click = show/hide the window; right click = menu (on/off,
  preset, quit). Closing the window only hides it.
- **Switch** at the top right: turns the effect off (sound keeps playing, in plain stereo).
- **Presets**: *Movie*, *Music*, *Game*, or **Auto**, which picks for you:
  1. a game in the foreground (Steam game, full screen…) › Game;
  2. otherwise the app most of the sound comes from, even in the background (AirPlay2Win or
     Spotify › Music, VLC › Movie…), then the known app in the foreground;
  3. otherwise from the sound itself (dialogue, multichannel sound, impacts…), with a few
     seconds of hindsight so it doesn't keep switching.
  If an app is wrongly taken for a game, the "Ignore…" button under the presets makes
  SpatialHub ignore it (list in *Advanced*).
- **Sliders** (they change the preset shown, and are saved):
  - *Intensity*: 0% = plain stereo, 100% = full spatialization;
  - *Room*: from a small dry room to a large hall;
  - *Width*: how wide the sounds in front of you are spread.
- **Output**: device (automatic or your choice) and *Headphones* / *Speakers* mode (automatic,
  from the device type Windows reports). A jack is always called "Headphones" whatever is
  plugged into it: then pick the mode by hand. The choice is saved for that output, and can also
  be changed from the icon's right-click menu ("Output: headphones" / "Output: speakers") or
  with **Ctrl + Win + Alt + C**, which shows a small indicator at the bottom of the screen. The
  shortcut can be changed in `config.toml` (`hotkey` key, e.g. `"Ctrl+Alt+F9"`), applied on
  restart.
- **Windows volume**: the volume slider and keys control the virtual cable; SpatialHub copies
  that volume (and mute) to your real output, both ways. At launch, the real output's volume is
  the starting point. Can be turned off in *Advanced*.
- **Automatic level**: keeps the same loudness with the effect on or off, and a limiter
  prevents any clipping.
- **Direct apps** (*Output* section): the apps you add (e.g. Spotify, Deezer) play straight to
  your real output, without effect or equalizer. Handy for music while gaming: the game is
  spatialized, the music stays in clean stereo. "+ Add" lists the apps currently playing sound.
  When SpatialHub closes, they go back to the default output. If an app doesn't switch right
  away, restart playback. With "Only during a game" (on by default), redirection only happens
  while a game is in the foreground; 15 s after you leave it, the apps go back through
  SpatialHub.
- **Preset indicator**: when the applied preset changes (Movie, Music, Game), a small bubble
  shows it at the bottom of the screen for 1.5 s. Can be turned off in *Advanced*.
- **Bass** (under the equalizer): tight, distinct bass, smart-speaker style: stronger and
  firmer low end, cleaner low mids, and more bass when the volume is low. Saved per output. In
  speakers mode, tick "Subwoofer on this output" if there is one; otherwise SpatialHub adds the
  harmonics of bass notes too deep for small speakers (the ear fills in the note). Better to use
  this slider than to push the equalizer's low band.
- **Equalizer**: low (~120 Hz), mid (~1 kHz) and high (~6 kHz), from -12 to +12 dB. Shared by
  all presets, active even when spatial sound is off. Double-click a slider to reset it to 0,
  "Flat" to reset everything.
- **Updates**: SpatialHub regularly checks GitHub for a new version. If there is one, a box in
  the window announces it (and an entry appears at the top of the icon's menu): "Install and
  restart" downloads the new version, checks its SHA-256 checksum, puts it in place of the old
  one and restarts the app. Nothing is installed without your click. Can be turned off in
  *Advanced*, which also has a "Check now" button.

Settings are stored in `%APPDATA%\SpatialHub\config.toml` (with a `spatialhub.log` log file).
The list of known apps (`app_rules`) can be edited there by hand.

## Demo without installing anything

```powershell
.\target\release\spatialhub.exe --demo demo\spatialhub-demo-casque.wav
```

Writes a WAV file (to listen to **with headphones**) where a noise goes around the 7 virtual
speakers, first with the effect then without, to compare. `--demo-speakers` does the same for
speakers.

## Command-line options

| Option | Effect |
|---|---|
| `--window` | starts with the window open (default: in the background) |
| `--quit` | cleanly quits SpatialHub if it is running |
| `--list-devices` | lists the audio outputs (`*` = default output) |
| `--demo [file]` / `--demo-speakers [file]` | writes the demo |
| `--source <text>` / `--output <text>` | forces a device by name |
| `--screenshot <file.png>` | captures the window then quits (testing) |
| `--verbose` | detailed log |

The environment variable `SPATIALHUB_LANG=fr` or `en` forces the interface language.

## How it works

- **Capture**: WASAPI loopback on "CABLE Input".
- **Headphone spatialization**: each channel becomes a virtual speaker placed around the head.
  The HRTFs are computed (Brown & Duda spherical head model: delay between the ears, head
  shadow, pinna echoes), then completed by the early reflections of a virtual room (image
  sources) and a light reverb. An equalizer keeps the timbre close to the original stereo.
- **Speakers**: same rendering, less room, plus crosstalk cancellation to widen the stage; if
  your output is a real 5.1/7.1 system, the channels are sent directly.
- **Output**: event-driven WASAPI, with clock-drift compensation between the cable and the sound
  card. Total latency ≈ 45 ms.

## Troubleshooting

- **"Virtual cable not found"**: VB-Cable isn't installed, or the PC hasn't been restarted.
- **"Windows isn't sending its sound to SpatialHub"**: pick *CABLE Input* as the default output
  (button in the window).
- **No sound at all**: check the output chosen in SpatialHub, and that it isn't another virtual
  device.
- **An app (Discord, Teams…) plays on the wrong device**: in its settings, pick the Windows
  default device (or CABLE Input) as output.

## License

[MIT](LICENSE).
