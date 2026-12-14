//! Pressing things while audio is stopped (no cable, a device that went away). Nothing empties the
//! command queue then, so nothing may go into it, and nothing may be shown as playing.

mod common;

use common::{clip, BLOCK};
use ringpad_core::actions::{
    clear_pad, play_pad, send_last, set_pad_mode, set_pad_mute_mic, set_pad_volume, stop_all,
    ActionEvent, Session,
};
use ringpad_core::engine::{Engine, EngineConfig};
use ringpad_core::pads::PlayMode;

const RATE: u32 = 48_000;
/// Far more than the queue holds.
const PRESSES: usize = 500;
const EVERY_MODE: [PlayMode; 4] = [
    PlayMode::Restart,
    PlayMode::Overlap,
    PlayMode::Stop,
    PlayMode::Loop,
];

/// A session with a clip, and a pad in each play mode on pads 1 to 4.
fn board() -> (Engine, Session) {
    let (engine, handle) = Engine::new(EngineConfig::new(RATE, RATE, None, RATE));
    let mut session = Session::new(handle);
    let sound = clip(&vec![0.5; BLOCK * 50]);
    session.handle.load_send_clip(sound.clone()).expect("load");
    for (index, mode) in EVERY_MODE.into_iter().enumerate() {
        session
            .pads
            .store(index + 1, sound.clone(), "pad")
            .expect("store");
        session.pads.set_mode(index + 1, mode).expect("mode");
    }
    (engine, session)
}

fn nothing_plays(session: &Session) -> bool {
    !session.handle.sending()
        && !session.handle.send_player_playing()
        && !session.handle.previewing()
        && (1..=4).all(|slot| !session.handle.pad_voice_playing(slot))
}

#[test]
fn presses_while_audio_is_stopped_never_fail_and_show_nothing_playing() {
    let (engine, mut session) = board();
    drop(engine);
    let sound = clip(&[0.5; BLOCK]);
    for turn in 0..PRESSES {
        for slot in 1..=4 {
            let pressed = play_pad(&mut session, slot);
            assert!(
                matches!(pressed, Ok(ActionEvent::PlayingPad { .. })),
                "turn {turn}, pad {slot}: {pressed:?}"
            );
        }
        send_last(&mut session).expect("send");
        session.handle.play_send_clip(sound.clone()).expect("tone");
        session
            .handle
            .play_preview_clip(sound.clone())
            .expect("preview");
        set_pad_volume(&mut session, 1, 0.5).expect("volume");
        set_pad_mute_mic(&mut session, 1, true).expect("mute");
        assert!(nothing_plays(&session), "turn {turn}");
        stop_all(&mut session).expect("stop");
        session.handle.stop_send().expect("stop sending");
        session.handle.stop_preview().expect("stop preview");
    }
    set_pad_mode(&mut session, 1, PlayMode::Loop).expect("mode");
    clear_pad(&mut session, 2).expect("clear");
}

#[test]
fn a_clip_taken_on_before_a_restart_is_still_the_clip() {
    // The app hands the clip to the next engine, so it must be kept even with no engine to tell.
    let (engine, mut session) = board();
    drop(engine);
    for _ in 0..PRESSES {
        session
            .handle
            .load_send_clip(clip(&[0.1; 7]))
            .expect("load");
    }
    assert_eq!(session.handle.current_send_clip().len(), 7);
}

#[test]
fn sounds_cut_off_when_audio_stops_do_not_show_as_playing_for_ever() {
    let (mut engine, mut session) = board();
    play_pad(&mut session, 1).expect("play");
    play_pad(&mut session, 4).expect("play");
    let sound = clip(&vec![0.5; BLOCK * 50]);
    session.handle.play_preview_clip(sound).expect("preview");
    engine.render_virtual_mic(&mut [0.0; BLOCK]);
    engine.render_headphones(&mut [0.0; BLOCK]);
    assert!(session.handle.sending() && session.handle.send_player_playing());
    assert!(session.handle.previewing() && session.handle.pad_voice_playing(4));
    drop(engine);
    assert!(nothing_plays(&session));
}

#[test]
fn a_press_right_after_another_still_counts_while_audio_runs() {
    let (mut engine, mut session) = board();
    assert_eq!(
        play_pad(&mut session, 4).expect("play"),
        ActionEvent::PlayingPad { slot: 4 }
    );
    assert_eq!(
        play_pad(&mut session, 4).expect("stop"),
        ActionEvent::StoppedPad { slot: 4 }
    );
    play_pad(&mut session, 4).expect("play");
    engine.render_virtual_mic(&mut [0.0; BLOCK]);
    assert!(session.handle.sending());
}
