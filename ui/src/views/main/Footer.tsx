import type { Meters, PadInfo, Playback, Settings } from '../../engine/types'
import { LevelMeter } from '../../components/LevelMeter'
import { Slider } from '../../components/controls'
import { keyLabel } from '../../keys'
import { useEngine } from '../../state/EngineProvider'

interface FooterProps {
  settings: Settings
}

const readOut = (meters: Meters) => meters.outgoing

/** Whether a pad that is sounding now keeps the mic quiet. */
function padMutesMic(pads: Array<PadInfo | null>, playback: Playback): boolean {
  return pads.some((pad, slot) => pad?.muteMic === true && playback.padsPlaying?.[slot] === true)
}

/**
 * What your team hears: one meter for everything going into the virtual mic (your voice and
 * clips), whether the mic is open, and how loud clips are for them.
 */
export function Footer({ settings }: FooterProps) {
  const { api, state } = useEngine()
  const holding = state.talk.holding.map(keyLabel).join(' + ')
  // A mic the person turned off is off, whatever the pads do.
  const muted = settings.micEnabled && state.talk.micOpen && padMutesMic(state.pads, state.playback)
  const showMic = settings.micMode !== 'open' || muted
  const micText = muted ? 'Mic muted' : state.talk.micOpen ? 'Mic on' : 'Mic off'
  return (
    <footer className="footer">
      <div className="footer-head">
        <span className="label">Your team hears</span>
        <span className="talk-status">
          {showMic ? <span className={`status-chip ${state.talk.micOpen && !muted ? 'filled' : 'outline'}`}>{micText}</span> : null}
          {holding ? <span className="status-chip outline">Holding {holding}</span> : null}
        </span>
      </div>
      <LevelMeter label="What your team hears" read={readOut} className="out-meter" />
      {state.talk.blocked ? (
        <span className="meter-error" role="alert">
          {state.talk.blocked}
        </span>
      ) : null}
      <Slider
        label="Clip volume"
        value={settings.sendVolume}
        min={0}
        max={1}
        step={0.01}
        percent
        onChange={(sendVolume) => void api.updateSettings({ patch: { sendVolume } })}
      />
    </footer>
  )
}
