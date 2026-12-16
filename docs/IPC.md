# Ringpad UI IPC contract

The UI calls Tauri commands with camelCase argument objects and listens to the event names below. Commands reject with a string message.

## Types

`ThemePreference`: `system | light | dark`.

`DeviceInfo`: `id`, `name`, `direction: output | input`, `isDefault`, `virtualCable: vbcable | voicemod | voicemeeter | other | null`.

`AudioApp`: `pid`, `exe`, `name`, `active`, `peak` from `0` to `1`.

`SourceSetting`: `{ kind: 'default' }`, `{ kind: 'device', id }`, or `{ kind: 'app', exe, name }`.

`Hotkeys`: `grab`, `send`, `sendAlt`, `stop`, `save`, `talk`, each a key string or `null`. `talk` defaults to `null`; the others default as in `DEFAULT_HOTKEYS`.

`MicMode`: `open | pushToTalk | toggle`.

`PressTalkKeys`: `off | clips | clipsAndMic`.

`TalkState`: `micOpen` (whether the real mic reaches the cable right now; always true in `open` mode), `holding` (game talk keys Ringpad is holding down right now, as key strings), `blocked` (a sentence saying why Windows refused the key press, or `null`).

`Settings`: theme, source, relaySource, virtualOutput, mic, micEnabled, headphones, sendVolume, monitorVolume, ducking, historySeconds, grabSeconds, hotkeys, startMinimized, startWithWindows, clipRetentionDays, firstRunDone, micMode, pressTalkKeys, gameTalkKeys, talkLeadMs, talkTailMs, talkOnlyApp, evenLoudness.

`evenLoudness` (default `true`): each new clip and each imported sound is brought to -18 LUFS (EBU R 128 integrated loudness) with its highest sample at or below -1 dBFS, and an imported sound has the silence at its ends cut. A quiet sound is turned up 18 dB at most. With it off a clip is scaled so its highest sample is at 0.9, as in 0.1, and a file is imported as it is. Sounds already on pads are never changed, and neither is the file a sound was imported from: a pad plays its own copy.

Talk settings and defaults: `micMode` `open`; `pressTalkKeys` `off`; `gameTalkKeys` `['v']` (1 to 3 key strings); `talkLeadMs` `100` (0 to 500); `talkTailMs` `250` (0 to 2000); `talkOnlyApp` `null` (an exe file name such as `VALORANT-Win64-Shipping.exe`; `null` means any app).

`EngineStatus`: `{ kind: 'starting' }`, `{ kind: 'running', sourceLabel }`, `{ kind: 'waiting', sourceLabel }`, `{ kind: 'stopped', reason }`, or `{ kind: 'needsSetup', reason }`. `waiting` means Ringpad records one app that is closed: audio still runs, so the mic passes through and clips and pads still play, and recording starts on its own when the app opens. If the recorded app closes while Ringpad runs, the status turns to `waiting` within a few seconds and recording picks up the app's new process when it opens again.

`ShownStatus`: an `EngineStatus` with a `number` next to its `kind`. The number goes up with each change. A snapshot can arrive after the `status` event of a newer status, so the UI keeps the one with the higher number.

`ClipInfo`: `id`, `seconds`, `peaks` with 120 values, `savedPath`.

`PadInfo`: `slot` from `0` to `7`, `name`, `seconds`, `volume`, `hotkey`, `mode`, `muteMic`, `peaks` with 48 values.

`mode` is what a press does: `restart` (the default, and how every pad saved before modes existed loads), `overlap`, `stop` or `loop`. See Play modes below.

`muteMic` (default `false`, also for every pad saved before it existed): the person's mic goes quiet while this pad sounds. See Pads that mute the mic below.

`Meters`: `source`, `mic`, `outgoing`, each `0` to `1`.

`Playback`: `sending`, `previewing`, `saveArmed`, `pad` (a 0-based pad being sent, or `null` when the clip is or nothing is), `padsPlaying` (eight booleans by slot: every pad sounding now, several when pads overlap). While the clip is going out `pad` is `null` even if pads play over it.

`ShownSettings`, `ShownPlayback`, `ShownTalk`: `Settings`, `Playback` or `TalkState` with a `number` next to the rest. `ShownPads`: `{ number, pads }`, with `pads` as `(PadInfo | null)[]`. `ShownClip`: `{ number, clip }`, with `clip` as the last `ClipInfo` grabbed, or `null` before the first. `ShownDevices`: `{ number, devices }`, with `devices` as `DeviceInfo[]`; readers of Windows' device list take turns, so a later reading has the higher number. The number goes up with each reading of any of them, taken under the lock the value is read under. A snapshot can arrive after the event of a newer reading, so the UI keeps the one with the higher number of each, as it does for the status.

`Snapshot`: page, version, backend, status, settings, devices, clip, pads, playback, virtualCaptureHint, talk. `page` is the number of the page that asked; see `order` under `set_pad_volume`. `status` is a `ShownStatus`; `settings`, `pads`, `playback`, `talk`, `clip` and `devices` are a `ShownSettings`, `ShownPads`, `ShownPlayback`, `ShownTalk`, `ShownClip` and `ShownDevices`.

`CableInstall`: `installed | declined | needsRestart`.

## Commands

- `get_snapshot() -> Snapshot`
- `list_devices() -> DeviceInfo[]`: also emits `devices`, numbered. The UI takes the list from that event, not from the answer, which has no number.
- `list_audio_apps() -> AudioApp[]`
- `mic_users() -> MicUser[]`: apps recording from any microphone right now, from each input endpoint's active audio sessions. `MicUser`: `{ pid, exe, name, mic, ringpad }`; `mic` is the microphone's name and `ringpad` is true when it is Ringpad's (the recording side of the virtual cable Ringpad plays into, such as CABLE Output). Discord records in a call or on its Voice & Video page; games record with voice chat on. Setup uses it to tick off "Discord can hear Ringpad", or to say which other mic Discord is on.
- `update_settings({ patch, order }) -> Settings`: `order` is described under `set_pad_volume`.
- `grab_clip() -> ClipInfo`
- `preview_clip()`
- `send_clip()`: plays the clip (the last `grab_clip`) to the cable. Playing a pad or the test tone never replaces the clip, so `send_clip` and `save_clip_to_pad` still use it afterwards.
- `stop_all()`
- `save_clip_to_pad({ slot }) -> PadInfo`: over a filled pad the sound changes; its volume, hotkey, mode and `muteMic` stay, and so does a name the person typed. Any other name goes with the old sound: a clip has no name of its own, so the pad is called `Pad N`, as an empty pad would be. There is no undo. The save hotkey does the same.
- `play_pad({ slot })`
- `import_pad({ slot, path }) -> PadInfo`: the pad is called after the file, unless the person typed the name it has.
- `pick_sound_file() -> string | null`: opens Windows' file picker for a WAV, MP3, OGG or FLAC file; `null` when it is closed without one. Clicking an empty pad with no clip calls it, then `import_pad`.
- `rename_pad({ slot, name }) -> PadInfo`: an empty name, or `Pad N`, gives the name back, so the next sound brings its own. `pads.json` keeps whether a name was typed in `nameTyped`; a file without it counts every name but `Pad N` as typed.
- `set_pad_volume({ slot, volume, order }) -> PadInfo`: also changes the pad while it sounds, in every play mode. The new level is reached within 8 ms, as a ramp and not a jump, so a dragged slider does not click.
- `set_pad_hotkey({ slot, hotkey }) -> PadInfo`
- `set_pad_mode({ slot, mode }) -> PadInfo`: `mode` is `restart`, `overlap`, `stop` or `loop`. Stops the pad if it is playing, so a running loop is not left without a press to stop it.
- `order` is `{ page, count }`: `page` is the number from the page's snapshot, which grows each time a page opens, and `count` grows with every `set_pad_volume` and `update_settings` the page sends. Commands run side by side, so a later one can arrive first, also one from a window that was opened again; the backend keeps the newest value of each pad volume and each setting (`app/src/changes.rs`). The UI sends every change at once and never holds one back, because what waits in the web view is lost when the window closes. While a slider is dragged the backend skips the values that a newer one overtook.
- `set_pad_mute_mic({ slot, muteMic }) -> PadInfo`: also takes effect for the pad while it sounds.
- `clear_pad({ slot })`
- `begin_key_capture()`: the next key pressed goes to `key-captured` instead of what it is bound to, until `cancel_key_capture()` or the window closes.
- `cancel_key_capture()`
- `play_test_tone()`
- `open_external({ url })`
- `open_clips_folder()`
- `test_talk_keys()`: holds `gameTalkKeys` for 2 seconds (ignoring `talkOnlyApp`) and emits `talk` as it presses and releases. Rejects with the `blocked` sentence when Windows refuses the press.
- `install_virtual_mic() -> CableInstall`: runs the bundled VB-CABLE setup (`vbcable/VBCABLE_Setup_x64.exe -i -h` under the resource folder) through the Windows admin prompt and waits for it. `declined` means No at the admin prompt. After setup exits it lists devices for up to 10 s: `installed` once VB-CABLE's playback side shows up (and emits `devices`), else `needsRestart`. Rejects when the setup is missing or still running after 10 minutes. The UI then sets `virtualOutput` to CABLE Input.

## Events

- `status: ShownStatus`
- `meters: Meters`
- `live: { peaks: number[] }`
- `clip: ShownClip`, after each grab.
- `pads: ShownPads`
- `playback: ShownPlayback`
- `devices: ShownDevices`, when Windows' devices change, after `list_devices` and after VB-CABLE installs.
- `settings: ShownSettings`
- `key-captured: { key }`
- `error: { message }`
- `talk: ShownTalk`, sent whenever it changes, and again when it goes back to what an earlier event said after a snapshot showed otherwise.

## UI decisions

Pad slots are zero-based everywhere in the UI contract. The first pad is `slot: 0`.

Play modes. The engine has two lanes into the cable. The send player holds one sound: the clip, the test tone, or a `restart` pad. Whatever starts there plays alone: it replaces what the send player had and stops every pad in the other lane. The other lane has 16 voices that are added together: an `overlap`, `stop` or `loop` pad plays on a voice, over the send player and over each other.

- `restart`: `play_pad` starts the pad from the beginning and cuts everything else.
- `overlap`: each `play_pad` adds another copy. Past 16 voices the oldest sound makes room.
- `stop`: `play_pad` starts the pad, and stops it if it is playing.
- `loop`: as `stop`, and the sound repeats until then.

`stop_all()` and the stop hotkey stop both lanes. Clearing a pad or changing its mode stops that pad in whichever lane it plays, with the same short fade, and leaves other sounds alone.

With audio stopped (`stopped` or `needsSetup`), the play and stop commands succeed and do nothing: there is no error, no game talk key is pressed, nothing starts late when audio comes back, and `Playback` reports nothing as playing. The status says why it is quiet.

Pad volume. A pad's volume is applied as it plays, after even loudness (which is part of the pad's own sound) and before the limiter. So moving it changes a sounding pad by exactly that much, and a stack of pads turned up still stays under full scale.

Pads that mute the mic. While any pad with `muteMic` sounds, in either lane, the mic does not reach the cable: it fades out over 10 ms when the first one starts and back in over 150 ms when the last one ends, is stopped or cut, or has `muteMic` turned off. `stop_all()` ends them all. This is apart from the mic gate (see Talk) and from `ducking`: the mic is heard only when the gate is open and no pad mutes it, so a pad never turns on a mic the person turned off, and `TalkState.micOpen` does not change. The footer shows "Mic muted" meanwhile.

Limiter. Everything that goes to the cable (pads, the clip, the mic) passes one limiter, and so does what plays in the headphones. Below full scale it changes nothing. When several sounds add up past full scale it turns the whole mix down at once and lets it back up over about 80 ms, instead of flattening the waves. The `meters.outgoing` peak is read after it, so it is what listeners get.

The UI cancel link for save-arm calls `stop_all()` because there is no separate cancel-save command.

`open_external` is only called for `https://` links.

## Talk (push-to-talk and the game's talk key)

Mic gate. In `open` mode the real mic is always mixed into the cable (as before). In `pushToTalk` mode it is mixed only while `hotkeys.talk` is held. In `toggle` mode each press of `hotkeys.talk` turns it on or off. Clips and pads always reach the cable. The gate fades over 5 ms so it does not click. The stop hotkey and `stop_all()` also turn a toggled mic off and release any held game keys. With `micMode` not `open` and `hotkeys.talk` `null`, the mic stays off.

Pressing the game's talk key. For games whose voice chat is push-to-talk only (Valorant team voice), Ringpad can hold the game's own key with a normal Windows key press (`SendInput` with scan codes; no driver, nothing injected into games).
- `off`: never.
- `clips`: while a clip or pad plays into the cable, Ringpad holds every key in `gameTalkKeys`. If it is not already holding them, it presses them first and starts the clip `talkLeadMs` later, so the first word is not cut. A stop in that time cancels the start, and so does clearing the pad, changing its mode or a restart of the audio. Sounds asked for in that time start together when it is over, in the order they were asked for. A press that stops a pad is done at once and presses no talk key. It releases them `talkTailMs` after the last clip ends.
- `clipsAndMic`: as `clips`, and also while the mic gate is on in `pushToTalk` or `toggle` mode (released `talkTailMs` after both stop). This is toggle-to-talk for push-to-talk games: press `hotkeys.talk` once and Ringpad holds the game key until the next press.
- With `talkOnlyApp` set, keys are pressed only while that exe owns the foreground window (clips still play, without the key, otherwise), so a `v` never lands in a chat box.
- If the user releases a game talk key with their own hand while Ringpad wants it held, Ringpad presses it again. If the user is already holding it, Ringpad does not press it again.
- Ringpad's hotkey listener ignores the synthetic presses Ringpad itself sends.
- On quit Ringpad releases every key it holds. If it crashed while holding keys, it releases them at the next start.
- When the foreground app runs as administrator and Ringpad does not, Windows drops the presses. Ringpad then sets `blocked` to a sentence naming the exe and suggesting running Ringpad as administrator, and notes it in the log file. A key it was already holding is released once another app is in front.

`hotkeys.talk` may equal a game talk key (toggle on `v` works). It must not equal another Ringpad hotkey or a pad hotkey. `gameTalkKeys` must not contain a Ringpad hotkey other than `hotkeys.talk`.
