//! Checks the audio service against the real virtual cable and the default output.
//!
//! On its own it plays two tones, one of them on the default output. With `--cable-only` it makes
//! no sound anyone hears, see `cable_only`.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use ringpad_core::clip::clip_from_vec;
    use ringpad_windows::devices::{list_devices, matching_capture_side, pick_virtual_output};
    use ringpad_windows::service::{AudioService, ServiceConfig, SourceSpec};

    wasapi::initialize_mta().ok()?;
    if std::env::args().any(|arg| arg == "--cable-only") {
        return cable_only();
    }
    let devices = list_devices()?;
    let virtual_output = pick_virtual_output(&devices, None)?;
    let capture_side = matching_capture_side(&virtual_output, &devices)
        .ok_or("could not find virtual cable capture side")?;

    let config = ServiceConfig {
        source: SourceSpec::DefaultOutputLoopback,
        virtual_output_id: virtual_output.id.clone(),
        mic_id: None,
        headphones_id: None,
        send_volume: 1.0,
        monitor_volume: 0.0,
        ducking: false,
        history_seconds: 30.0,
        forward_source: false,
        mic_open: Default::default(),
    };
    let (_service, mut handle) = AudioService::start(config)?;

    let mut capture = open_capture(&capture_side.id)?;
    let send_clip = sine(440.0, 1.0, 0.5);
    handle.play_send_clip(clip_from_vec(send_clip))?;
    let recorded = record_mono(&mut capture, 72_000)?;
    let pass_virtual = tone_pass(&recorded, 440.0);
    println!(
        "virtual mic {} 440={:.3} 1000={:.3} delay_samples={:?}",
        label(pass_virtual.pass),
        pass_virtual.target,
        pass_virtual.reference,
        first_above(&recorded, 0.05)
    );

    play_default_output_tone(660.0, 1.0, 0.5)?;
    std::thread::sleep(std::time::Duration::from_millis(200));
    let history = handle.history().last(48_000);
    let pass_source = tone_pass(&history, 660.0);
    println!(
        "source capture {} 660={:.3} 1000={:.3}",
        label(pass_source.pass),
        pass_source.target,
        pass_source.reference
    );

    if pass_virtual.pass && pass_source.pass {
        println!("PASS");
        Ok(())
    } else {
        println!("FAIL");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("loopcheck is only available on Windows");
}

/// Checks the service on the virtual cable alone, twice in a row as after a restart. Opens no
/// speakers, headphones or microphone, and changes no setting. The tone is at the edge of hearing
/// and quiet, and nothing is played while an app records from the cable.
#[cfg(windows)]
fn cable_only() -> Result<(), Box<dyn std::error::Error>> {
    use ringpad_windows::devices::{list_devices, matching_capture_side, pick_virtual_output};
    use ringpad_windows::sessions::apps_using_device;

    let devices = list_devices()?;
    let cable = pick_virtual_output(&devices, None)?;
    let recording_side = matching_capture_side(&cable, &devices)
        .ok_or("could not find virtual cable capture side")?;
    if cable.is_default {
        return Err("not run: the cable is the default output".into());
    }
    if let Some(app) = apps_using_device(&recording_side.id)?
        .into_iter()
        .find(|app| app.active)
    {
        return Err(format!("not run: {} records from the cable", app.exe_name).into());
    }
    let mut all = true;
    for start in 1..=2 {
        println!("start {start} on {}", cable.name);
        for (what, pass) in check_cable(&cable.id, &recording_side.id)? {
            println!("  {} {what}", label(pass));
            all &= pass;
        }
    }
    println!("{}", label(all));
    if all {
        Ok(())
    } else {
        Err("a check failed".into())
    }
}

/// Starts the service, loops a pad, moves its volume, stops it, and listens on both sides.
#[cfg(windows)]
fn check_cable(
    cable: &str,
    recording_side: &str,
) -> Result<Vec<(String, bool)>, Box<dyn std::error::Error>> {
    use ringpad_core::clip::clip_from_vec;
    use ringpad_core::pads::PadSound;
    use ringpad_windows::service::{AudioService, ServiceConfig, ServiceStatus, SourceSpec};

    const HZ: f32 = 19_000.0;
    const HALF_A_SECOND: usize = 24_000;

    let (service, mut handle) = AudioService::start(ServiceConfig {
        source: SourceSpec::DeviceLoopback(cable.to_string()),
        virtual_output_id: cable.to_string(),
        mic_id: None,
        headphones_id: None,
        send_volume: 1.0,
        monitor_volume: 0.0,
        ducking: false,
        history_seconds: 10.0,
        forward_source: false,
        mic_open: Default::default(),
    })?;
    // Time for a change to get through the cable, then how loud the tone is on its other side.
    let level = || -> Result<f32, Box<dyn std::error::Error>> {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let recorded = record_mono(&mut open_capture(recording_side)?, HALF_A_SECOND)?;
        Ok(amplitude(&recorded, HZ))
    };
    let before = level()?;
    let pad = PadSound {
        slot: 1,
        clip: clip_from_vec(sine(HZ, 1.0, 0.02)),
        volume: 1.0,
        mute_mic: false,
    };
    handle.play_pad_voice(pad, true)?;
    let full = level()?;
    let running = service.status() == ServiceStatus::Running;
    let lit = handle.pad_voice_playing(1);
    let history = amplitude(&handle.history().last(HALF_A_SECOND), HZ);
    handle.set_pad_volume(1, 0.5)?;
    let half = level()?;
    handle.stop_pad(1);
    let after = level()?;
    let dark = !handle.pad_voice_playing(1);
    service.stop();
    Ok(vec![
        (
            format!("running, the pad is lit: {running}, {lit}"),
            running && lit,
        ),
        (
            format!("the loop arrives: {before:.6} before, {full:.6} with it"),
            full > 0.001 && full > before * 20.0,
        ),
        (
            format!("the history records it: {history:.6}"),
            history > full * 0.5,
        ),
        (
            format!("half the volume while it plays: {half:.6}"),
            (half / full - 0.5).abs() < 0.05,
        ),
        (
            format!("stopped: {after:.6}, dark: {dark}"),
            after < full / 20.0 && dark,
        ),
        (
            "the audio thread is gone after the stop".to_string(),
            handle.audio_stopped(),
        ),
    ])
}

/// The level of one tone in `samples`, as the peak of its wave.
#[cfg(windows)]
fn amplitude(samples: &[f32], hz: f32) -> f32 {
    // In short pieces: the running sums lose precision over long ones.
    let pieces: Vec<f32> = samples
        .as_chunks::<480>()
        .0
        .iter()
        .map(|piece| 2.0 * goertzel(piece, hz).max(0.0).sqrt() / piece.len() as f32)
        .collect();
    pieces.iter().sum::<f32>() / pieces.len().max(1) as f32
}

#[cfg(windows)]
struct Capture {
    client: wasapi::AudioClient,
    capture: wasapi::AudioCaptureClient,
    event: wasapi::Handle,
}

#[cfg(windows)]
fn open_capture(id: &str) -> Result<Capture, Box<dyn std::error::Error>> {
    let enumerator = wasapi::DeviceEnumerator::new()?;
    let device = enumerator.get_device(id)?;
    let mut client = device.get_iaudioclient()?;
    client.initialize_client(
        &format(),
        &wasapi::Direction::Capture,
        &wasapi::StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        },
    )?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    Ok(Capture {
        client,
        capture,
        event,
    })
}

#[cfg(windows)]
fn record_mono(
    stream: &mut Capture,
    wanted: usize,
) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let mut out = Vec::with_capacity(wanted);
    let mut bytes = vec![0_u8; 48_000 * 8];
    let mut mono = vec![0.0_f32; 48_000];
    while out.len() < wanted {
        stream.event.wait_for_event(200)?;
        loop {
            let frames = stream.capture.get_next_packet_size()?.unwrap_or(0) as usize;
            if frames == 0 {
                break;
            }
            let byte_len = frames * 8;
            if byte_len > bytes.len() {
                bytes.resize(byte_len, 0);
                mono.resize(frames, 0.0);
            }
            let (read, info) = stream.capture.read_from_device(&mut bytes[..byte_len])?;
            let read = read as usize;
            if info.flags.silent {
                out.resize(out.len() + read, 0.0);
            } else {
                ringpad_windows::mixdown::stereo_bytes_to_mono(&bytes[..read * 8], &mut mono);
                out.extend_from_slice(&mono[..read]);
            }
            if out.len() >= wanted {
                break;
            }
        }
    }
    let _ = stream.client.stop_stream();
    out.truncate(wanted);
    Ok(out)
}

#[cfg(windows)]
fn play_default_output_tone(
    freq: f32,
    seconds: f32,
    amp: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    let enumerator = wasapi::DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(&wasapi::Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    client.initialize_client(
        &format(),
        &wasapi::Direction::Render,
        &wasapi::StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 0,
        },
    )?;
    let event = client.set_get_eventhandle()?;
    let render = client.get_audiorenderclient()?;
    let mut tone = sine(freq, seconds, amp);
    let mut cursor = 0;
    let mut bytes = vec![0_u8; 48_000 * 8];
    let initial = client.get_available_space_in_frames()? as usize;
    write_render(
        &render,
        initial.min(tone.len()),
        &tone,
        &mut cursor,
        &mut bytes,
    )?;
    client.start_stream()?;
    while cursor < tone.len() {
        event.wait_for_event(200)?;
        let frames = client.get_available_space_in_frames()? as usize;
        write_render(&render, frames, &tone, &mut cursor, &mut bytes)?;
    }
    let _ = client.stop_stream();
    tone.clear();
    Ok(())
}

#[cfg(windows)]
fn write_render(
    render: &wasapi::AudioRenderClient,
    frames: usize,
    tone: &[f32],
    cursor: &mut usize,
    bytes: &mut [u8],
) -> Result<(), wasapi::WasapiError> {
    let frames = frames.min(tone.len().saturating_sub(*cursor));
    if frames == 0 {
        return Ok(());
    }
    ringpad_windows::mixdown::mono_to_stereo_bytes(&tone[*cursor..*cursor + frames], bytes);
    render.write_to_device(frames, &bytes[..frames * 8], None)?;
    *cursor += frames;
    Ok(())
}

#[cfg(windows)]
fn format() -> wasapi::WaveFormat {
    wasapi::WaveFormat::new(32, 32, &wasapi::SampleType::Float, 48_000, 2, None)
}

#[cfg(windows)]
fn sine(freq: f32, seconds: f32, amp: f32) -> Vec<f32> {
    let len = (seconds * 48_000.0) as usize;
    (0..len)
        .map(|i| {
            let phase = i as f32 * freq * std::f32::consts::TAU / 48_000.0;
            phase.sin() * amp
        })
        .collect()
}

#[cfg(windows)]
struct ToneResult {
    pass: bool,
    target: f32,
    reference: f32,
}

#[cfg(windows)]
fn tone_pass(samples: &[f32], target_hz: f32) -> ToneResult {
    let target = goertzel(samples, target_hz);
    let reference = goertzel(samples, 1000.0).max(1e-9);
    ToneResult {
        pass: target >= reference * 10.0,
        target,
        reference,
    }
}

#[cfg(windows)]
fn goertzel(samples: &[f32], hz: f32) -> f32 {
    let omega = std::f32::consts::TAU * hz / 48_000.0;
    let coeff = 2.0 * omega.cos();
    let mut s1 = 0.0;
    let mut s2 = 0.0;
    for sample in samples {
        let s0 = sample + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

#[cfg(windows)]
fn first_above(samples: &[f32], threshold: f32) -> Option<usize> {
    samples.iter().position(|sample| sample.abs() > threshold)
}

#[cfg(windows)]
fn label(pass: bool) -> &'static str {
    if pass {
        "PASS"
    } else {
        "FAIL"
    }
}
