import { useState } from 'react'
import { PLAY_MODES, type PadInfo, type PlayMode } from '../../engine/types'
import { Segmented, Sheet, Slider, Toggle } from '../../components/controls'
import { TrashIcon } from '../../components/icons'
import { useEngine } from '../../state/EngineProvider'
import { HotkeyRow } from '../SettingsHotkeys'

interface PadSheetProps {
  pad: PadInfo
  slot: number
  close: () => void
}

const MODE_LABELS: Record<PlayMode, string> = {
  restart: 'Restart',
  overlap: 'Overlap',
  stop: 'Stop',
  loop: 'Loop',
}

/** What each mode does, in the words of someone pressing the pad. */
export const MODE_HINTS: Record<PlayMode, string> = {
  restart: 'Plays alone and cuts other sounds. Press again to start over.',
  overlap: 'Plays over other sounds. Press again to add another.',
  stop: 'Plays over other sounds. Press again to stop it.',
  loop: 'Repeats over other sounds until you press again.',
}

/** Rename, volume, play mode, mic, hotkey and clear for one pad. */
export function PadSheet({ pad, slot, close }: PadSheetProps) {
  const { api } = useEngine()
  const [name, setName] = useState(pad.name)
  const [confirming, setConfirming] = useState(false)
  const rename = () => {
    const trimmed = name.trim()
    if (trimmed && trimmed !== pad.name) void api.renamePad({ slot, name: trimmed })
  }
  return (
    <Sheet title={`Pad ${slot + 1}`} onClose={close}>
      <label className="field">
        <span className="label">Name</span>
        <input
          type="text"
          value={name}
          maxLength={40}
          onChange={(event) => setName(event.currentTarget.value)}
          onBlur={rename}
          onKeyDown={(event) => {
            if (event.key === 'Enter') rename()
          }}
        />
      </label>
      <Slider
        label="Volume"
        value={pad.volume}
        min={0}
        max={1}
        step={0.01}
        percent
        onChange={(volume) => void api.setPadVolume({ slot, volume })}
      />
      <div className="field">
        <span className="label">Play mode</span>
        <Segmented
          label="Play mode"
          options={PLAY_MODES}
          value={pad.mode}
          labels={MODE_LABELS}
          onChange={(mode) => void api.setPadMode({ slot, mode })}
        />
        <span className="hint" role="status">
          {MODE_HINTS[pad.mode]}
        </span>
      </div>
      <Toggle
        checked={pad.muteMic}
        label="Mute my mic while this pad plays"
        hint="Your mic comes back when the sound stops."
        onChange={(muteMic) => void api.setPadMuteMic({ slot, muteMic })}
      />
      <div className="hotkey-list">
        <HotkeyRow label="Hotkey" target={{ kind: 'pad', slot }} value={pad.hotkey} />
      </div>
      <span className="hint">To replace the sound, drop an audio file on the pad.</span>
      <div className="sheet-actions">
        {confirming ? (
          <>
            <span className="hint">Clear this pad?</span>
            <button type="button" className="button small primary" onClick={() => void api.clearPad({ slot }).then(close)}>
              Clear
            </button>
            <button type="button" className="button small" onClick={() => setConfirming(false)}>
              Keep
            </button>
          </>
        ) : (
          <>
            <button type="button" className="button small" onClick={() => setConfirming(true)}>
              <TrashIcon /> Clear pad
            </button>
            <button type="button" className="button small primary" onClick={close}>
              Done
            </button>
          </>
        )}
      </div>
    </Sheet>
  )
}
