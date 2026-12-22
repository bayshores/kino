use std::f64::consts::PI;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use kino_schema::{Animation, LayerType, create_layer};
use serde_json::json;

use crate::analyze::{
    AUDIO_LEVELS_VERSION, AUDIO_PEAK_VERSION, AudioPeaksEnvelope, LEVELS_PER_SECOND,
    LoudnessTarget, analyze_loudness, extract_audio_bands, extract_waveform_peaks,
    extract_waveform_peaks_default, plan_loudness_gain,
};
use crate::decode::{
    ClipCacheKey, DecodedClipCache, StereoAudio, decode_bytes, decode_media_sound,
    probe_audio_source, resample_planar_stereo,
};
use crate::dsp::{
    AudioMixer, BusCompressor, BusCompressorConfig, ExternalStemBuffers, LevelLine, MixerConfig,
    MixerTrack, SmoothedBiquad, TruePeakLimiter, VoiceCleanupChain, apply_true_peak_guard,
    db_to_linear, drum_dropout_envelope, linear_to_db, pan_gains,
};
use crate::export::{
    ExportAudioCodec, FfmpegAudioExportOptions, WavSampleFormat, build_ffmpeg_pipe_args,
    encode_wav_bytes, stream_mixer_f32le, stream_mixer_to_wav, write_wav_file,
};
use crate::fx::{
    ParametricEq4Processor, SaturationProcessor, StereoWidthProcessor, TransientShaper,
    time_stretch_wsola,
};
use crate::live::LiveAudioEngine;
use crate::{OUTPUT_SAMPLE_RATE, TRUE_PEAK_TARGET_DBTP};

/// Generates a stereo sine wave buffer (`freq_l` Hz on L, `freq_r` Hz on R, peak `amp`).
fn synth_stereo_sine(
    sample_rate: u32,
    duration_s: f64,
    freq_l: f64,
    freq_r: f64,
    amp: f32,
) -> StereoAudio {
    let frames = (sample_rate as f64 * duration_s).round() as usize;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / sample_rate as f64;
        left.push(((2.0 * PI * freq_l * t).sin() as f32) * amp);
        right.push(((2.0 * PI * freq_r * t).sin() as f32) * amp);
    }
    StereoAudio::new(left, right, sample_rate, sample_rate, 2)
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn max_abs(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()))
}

// ---------------------------------------------------------------- Decode & Resample tests

#[test]
fn wav_encode_symphonia_decode_and_rubato_resample_44k1_to_48k() {
    // 44.1 kHz stereo tone: 440 Hz on L, 880 Hz on R, 0.5 s
    let src = synth_stereo_sine(44_100, 0.5, 440.0, 880.0, 0.5);
    let wav_bytes = encode_wav_bytes(&src, WavSampleFormat::Float32).expect("encode float WAV");

    // Probe header metadata first
    let info = probe_audio_source(Box::new(Cursor::new(wav_bytes.clone())), Some("wav"))
        .expect("probe WAV");
    assert_eq!(info.sample_rate, 44_100);
    assert_eq!(info.channels, 2);
    assert!(info.duration_seconds.unwrap_or(0.0) > 0.49);

    // Native decode via symphonia
    let native = decode_bytes(wav_bytes.clone(), Some("wav"), None).expect("decode native WAV");
    assert_eq!(native.sample_rate, 44_100);
    assert_eq!(native.len(), src.len());
    assert!((rms(&native.left) - rms(&src.left)).abs() < 1e-4);

    // Resampled decode (44.1 kHz -> 48 kHz) via symphonia + rubato
    let resampled = decode_bytes(wav_bytes, Some("wav"), Some(OUTPUT_SAMPLE_RATE))
        .expect("decode + resample WAV");
    assert_eq!(resampled.sample_rate, OUTPUT_SAMPLE_RATE);
    assert_eq!(resampled.source_sample_rate, 44_100);
    assert_eq!(resampled.source_channels, 2);

    let expected_frames = (0.5 * OUTPUT_SAMPLE_RATE as f64).round() as usize;
    assert!(
        (resampled.len() as isize - expected_frames as isize).abs() <= 4,
        "expected ~{expected_frames} frames, got {}",
        resampled.len()
    );

    // Measure RMS in the steady middle (ignoring tiny filter edge fade)
    let mid_start = resampled.len() / 5;
    let mid_end = (resampled.len() * 4) / 5;
    let expected_rms = 0.5 / 2.0_f64.sqrt();
    assert!(
        (rms(&resampled.left[mid_start..mid_end]) - expected_rms).abs() < 0.015,
        "left RMS mismatch after resample"
    );
    assert!(
        (rms(&resampled.right[mid_start..mid_end]) - expected_rms).abs() < 0.015,
        "right RMS mismatch after resample"
    );

    // Verify channel separation: zero-crossings of 880 Hz R should be ~2x 440 Hz L
    let zc = |s: &[f32]| -> usize { s.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count() };
    let zc_l = zc(&resampled.left[mid_start..mid_end]);
    let zc_r = zc(&resampled.right[mid_start..mid_end]);
    let ratio = zc_r as f64 / zc_l.max(1) as f64;
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "expected R/L freq ratio ~2.0, got {ratio} (zc_l={zc_l}, zc_r={zc_r})"
    );
}

#[test]
fn resample_supports_22k05_and_96k_and_pcm16_wav() {
    for &rate in &[22_050u32, 96_000u32] {
        let tone = synth_stereo_sine(rate, 0.25, 500.0, 500.0, 0.4);
        let wav = encode_wav_bytes(&tone, WavSampleFormat::Pcm16).expect("encode pcm16");
        let decoded = decode_bytes(wav, Some("wav"), Some(OUTPUT_SAMPLE_RATE)).expect("decode");
        assert_eq!(decoded.sample_rate, OUTPUT_SAMPLE_RATE);
        assert_eq!(decoded.source_sample_rate, rate);
        let expected = (0.25 * OUTPUT_SAMPLE_RATE as f64).round() as usize;
        assert!((decoded.len() as isize - expected as isize).abs() <= 8);
        let mid = &decoded.left[decoded.len() / 4..(decoded.len() * 3) / 4];
        assert!((rms(mid) - 0.4 / 2.0_f64.sqrt()).abs() < 0.02);
    }

    // Direct resampler call with non-trivial rate (32000 -> 48000)
    let tone = synth_stereo_sine(32_000, 0.2, 600.0, 600.0, 0.3);
    let (l, r) = resample_planar_stereo(&tone.left, &tone.right, 32_000, 48_000).expect("resample");
    assert_eq!(l.len(), r.len());
    assert!((l.len() as isize - 9600).abs() <= 4);
}

#[test]
fn lru_clip_cache_enforces_byte_budget_and_disk_keying() {
    // Each 1000-frame stereo clip = 8000 bytes. Budget = 18000 bytes -> holds at most 2 clips.
    let cache = DecodedClipCache::new(18_000, OUTPUT_SAMPLE_RATE);
    let clip_a = Arc::new(StereoAudio::silence(1000, OUTPUT_SAMPLE_RATE));
    let clip_b = Arc::new(StereoAudio::silence(1000, OUTPUT_SAMPLE_RATE));
    let clip_c = Arc::new(StereoAudio::silence(1000, OUTPUT_SAMPLE_RATE));
    let oversized = Arc::new(StereoAudio::silence(5000, OUTPUT_SAMPLE_RATE)); // 40000 bytes > budget

    let key_a = ClipCacheKey {
        path: PathBuf::from("a.wav"),
        size: 1,
        mtime_nanos: 1,
    };
    let key_b = ClipCacheKey {
        path: PathBuf::from("b.wav"),
        size: 2,
        mtime_nanos: 2,
    };
    let key_c = ClipCacheKey {
        path: PathBuf::from("c.wav"),
        size: 3,
        mtime_nanos: 3,
    };
    let key_big = ClipCacheKey {
        path: PathBuf::from("big.wav"),
        size: 4,
        mtime_nanos: 4,
    };

    cache.insert(key_a.clone(), clip_a);
    cache.insert(key_b.clone(), clip_b);
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().current_bytes, 16_000);

    // Touch A so B becomes least recently used
    assert!(cache.get_by_key(&key_a).is_some());
    assert_eq!(cache.stats().hits, 1);

    // Insert C -> evicts B, keeps A and C
    cache.insert(key_c.clone(), clip_c);
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 1);
    assert!(cache.get_by_key(&key_b).is_none());
    assert!(cache.get_by_key(&key_a).is_some());
    assert!(cache.get_by_key(&key_c).is_some());

    // Oversized clip is ignored without evicting existing entries
    cache.insert(key_big.clone(), oversized);
    assert!(cache.get_by_key(&key_big).is_none());
    assert_eq!(cache.stats().entries, 2);

    // Disk file test with temp file (cleaned up immediately)
    let tmp_path =
        std::env::temp_dir().join(format!("kino-audio-cache-test-{}.wav", std::process::id()));
    let disk_audio = synth_stereo_sine(44_100, 0.05, 440.0, 440.0, 0.25);
    write_wav_file(&tmp_path, &disk_audio, WavSampleFormat::Pcm16).expect("write temp wav");

    let disk_cache = DecodedClipCache::default_budget();
    let first = disk_cache.get_or_decode(&tmp_path).expect("first decode");
    let second = disk_cache.get_or_decode(&tmp_path).expect("cached hit");
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.sample_rate, OUTPUT_SAMPLE_RATE);
    assert_eq!(disk_cache.stats().hits, 1);
    assert_eq!(disk_cache.stats().misses, 1);

    let _ = std::fs::remove_file(&tmp_path);
}

// ---------------------------------------------------------------- EBU R128 Loudness tests

#[test]
fn ebur128_calibrated_minus_20_dbfs_sine_wave_accuracy() {
    // Stereo 1 kHz sine at -20.0 dBFS peak (amplitude = 0.1 on both L and R) for 5 seconds.
    // Per ITU-R BS.1770 / EBU Tech 3341 calibration:
    //   stereo power = A^2/2 + A^2/2 = A^2 = 0.01 -> 10*log10(0.01) = -20.0 dB
    //   K-weighting filter gain at 1 kHz (+0.691 dB) cancels the -0.691 dB offset -> -20.00 LUFS!
    let amp = db_to_linear(-20.0) as f32;
    let sine = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 5.0, 1000.0, 1000.0, amp);
    let report = analyze_loudness(&sine).expect("ebur128 analysis");

    let integrated = report.integrated_lufs.expect("integrated LUFS present");
    assert!(
        (integrated - (-20.0)).abs() < 0.1,
        "expected -20.0 LUFS (+/- 0.1) for calibrated -20 dBFS stereo 1 kHz sine, got {integrated:.3}"
    );

    let tp = report.true_peak_dbtp.expect("true peak present");
    assert!(
        (tp - (-20.0)).abs() < 0.15,
        "expected ~-20.0 dBTP true peak, got {tp:.3}"
    );

    let lra = report
        .loudness_range_lu
        .expect("LRA present for >= 4s clip");
    assert!(lra <= 0.5, "steady sine LRA should be ~0 LU, got {lra}");

    assert_eq!(report.curve.len(), 50);
    let plan_curve = report.to_loudness_curve();
    assert_eq!(plan_curve.momentary.len(), 50);

    // Gain plan toward Web (-14 LUFS) should request ~+6.0 dB without peak hold
    let gain_plan = plan_loudness_gain(&report, LoudnessTarget::Web).expect("web plan");
    assert!((gain_plan.gain_db - 6.0).abs() < 0.2);
    assert!(!gain_plan.held_by_peak);
    assert!(!gain_plan.capped);
    assert!(plan_loudness_gain(&report, LoudnessTarget::Off).is_none());

    // Silence should return None for loudness and true peak
    let silent = StereoAudio::silence(OUTPUT_SAMPLE_RATE as usize, OUTPUT_SAMPLE_RATE);
    let silent_report = analyze_loudness(&silent).expect("silent analysis");
    assert!(silent_report.integrated_lufs.is_none());
    assert!(silent_report.true_peak_dbtp.is_none());
}

// ---------------------------------------------------------------- DSP Biquad, Limiter, Fades, Mixing tests

#[test]
fn biquad_lowpass_and_highpass_attenuation_and_smooth_sweep() {
    let sr = OUTPUT_SAMPLE_RATE as f64;

    // Low-pass at 400 Hz: passes 100 Hz, strongly attenuates 4000 Hz
    let mut lp_low = SmoothedBiquad::new_lowpass(sr);
    let mut low_tone = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 100.0, 100.0, 0.5);
    let in_low_rms = rms(&low_tone.left[2000..]);
    lp_low.process_subblock(&mut low_tone.left, &mut low_tone.right, 400.0);
    let out_low_rms = rms(&low_tone.left[2000..]);
    let low_loss_db = linear_to_db(out_low_rms / in_low_rms);
    assert!(
        low_loss_db > -1.0,
        "100 Hz passband lost too much under 400 Hz LP: {low_loss_db:.2} dB"
    );

    let mut lp_high = SmoothedBiquad::new_lowpass(sr);
    let mut high_tone = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 4000.0, 4000.0, 0.5);
    let in_high_rms = rms(&high_tone.left[2000..]);
    lp_high.process_subblock(&mut high_tone.left, &mut high_tone.right, 400.0);
    let out_high_rms = rms(&high_tone.left[2000..]);
    let high_atten_db = linear_to_db(out_high_rms / in_high_rms);
    assert!(
        high_atten_db < -35.0,
        "4 kHz stopband should be attenuated > 35 dB by 400 Hz LP, got {high_atten_db:.2} dB"
    );

    // High-pass at 2000 Hz: strongly attenuates 100 Hz, passes 8000 Hz
    let mut hp_low = SmoothedBiquad::new_highpass(sr);
    let mut sub_tone = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 100.0, 100.0, 0.5);
    let in_sub_rms = rms(&sub_tone.left[2000..]);
    hp_low.process_subblock(&mut sub_tone.left, &mut sub_tone.right, 2000.0);
    let out_sub_rms = rms(&sub_tone.left[2000..]);
    let sub_atten_db = linear_to_db(out_sub_rms / in_sub_rms);
    assert!(
        sub_atten_db < -40.0,
        "100 Hz stopband should be attenuated > 40 dB by 2 kHz HP, got {sub_atten_db:.2} dB"
    );

    let mut hp_hi = SmoothedBiquad::new_highpass(sr);
    let mut air_tone = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 8000.0, 8000.0, 0.5);
    let in_air_rms = rms(&air_tone.left[2000..]);
    hp_hi.process_subblock(&mut air_tone.left, &mut air_tone.right, 2000.0);
    let out_air_rms = rms(&air_tone.left[2000..]);
    let air_loss_db = linear_to_db(out_air_rms / in_air_rms);
    assert!(
        air_loss_db > -1.0,
        "8 kHz passband lost too much under 2 kHz HP: {air_loss_db:.2} dB"
    );

    // Smooth log2(Hz) sweep via kino_schema Layer animation produces finite, click-free audio
    let mut layer = create_layer(LayerType::Audio);
    layer.media_duration = 0.5;
    layer.lowpass = Some(200.0);
    let sweep_anim: Animation = serde_json::from_value(json!({
        "id": "lp-sweep",
        "name": "Lowpass sweep",
        "kind": "custom",
        "start": 0.0,
        "duration": 0.5,
        "easing": "linear",
        "from": { "lowpass": 200.0 },
        "to": { "lowpass": 8000.0 }
    }))
    .expect("deserialize lowpass animation");
    layer.animations.push(sweep_anim);
    let range = kino_anim::MediaPlaybackRange {
        start: 0.0,
        end: 0.5,
        offset: 0.0,
        duration: 0.5,
        remapped: false,
    };
    let clip = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        0.5,
        2000.0,
        2000.0,
        0.5,
    ));
    let mut mixer = AudioMixer::default_48k();
    mixer.add_track(MixerTrack::from_layer(
        layer,
        range,
        clip,
        OUTPUT_SAMPLE_RATE,
    ));
    let rendered = mixer.render_all(0.5);
    assert!(rendered.left.iter().all(|s| s.is_finite()));
    // Early (cutoff ~200 Hz) should be much quieter than late (cutoff ~8000 Hz) for a 2 kHz tone!
    let early_rms = rms(&rendered.left[1000..4000]);
    let late_rms = rms(&rendered.left[rendered.len() - 4000..rendered.len() - 1000]);
    assert!(
        late_rms > early_rms * 5.0,
        "expected sweep to open 2 kHz tone: early={early_rms:.5}, late={late_rms:.5}"
    );
}

#[test]
fn brickwall_limiter_enforces_minus_1_dbtp_ceiling() {
    // Combine a very hot 1 kHz tone (+8 dBFS) with a 12 kHz tone (known to create inter-sample peaks)
    let frames = OUTPUT_SAMPLE_RATE as usize; // 1.0 s
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / OUTPUT_SAMPLE_RATE as f64;
        let s = (2.0 * PI * 1000.0 * t).sin() * 2.2 + (2.0 * PI * 12_000.0 * t).sin() * 0.8;
        left.push(s as f32);
        right.push(s as f32);
    }
    let hot = Arc::new(StereoAudio::new(
        left,
        right,
        OUTPUT_SAMPLE_RATE,
        OUTPUT_SAMPLE_RATE,
        2,
    ));

    let mut mixer = AudioMixer::new(MixerConfig {
        sample_rate: OUTPUT_SAMPLE_RATE,
        master_gain_db: 0.0,
        bus_compressor: BusCompressorConfig::OFF,
        limiter_enabled: true,
        limiter_ceiling_db: -1.0,
    });
    mixer.add_track(MixerTrack::new("hot", hot));
    let limited = mixer.render_all(1.0);

    // Measure actual EBU R128 true peak (4x ITU-R BS.1770 oversampled)
    let report = analyze_loudness(&limited).expect("measure limited mix");
    let tp = report.true_peak_dbtp.expect("true peak present");
    assert!(
        tp <= -1.0,
        "brickwall limiter failed ceiling: measured {tp:.3} dBTP (must be <= -1.0 dBTP)"
    );
    assert!(
        tp > -2.5,
        "brickwall limiter over-attenuated signal: measured {tp:.3} dBTP"
    );

    // Verify quiet signal (-12 dBFS) passes through untouched by the limiter
    let mut limiter = TruePeakLimiter::standard(OUTPUT_SAMPLE_RATE);
    let quiet = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.2, 440.0, 440.0, 0.25);
    let mut interleaved = quiet.to_interleaved();
    limiter.process_interleaved_in_place(&mut interleaved);
    let lat = limiter.latency_frames();
    let tail_l: Vec<f32> = interleaved[lat * 2..].iter().step_by(2).copied().collect();
    let expected_rms = 0.25 / 2.0_f64.sqrt();
    assert!((rms(&tail_l) - expected_rms).abs() < 0.005);
}

#[test]
fn multitrack_equal_power_crossfade_panning_speed_reverse_and_voice_dsp() {
    // 1. Equal-power crossfade between two uncorrelated tones (440 Hz and 700 Hz)
    // RMS power = sqrt(sin^2 + cos^2) * tone_rms = constant!
    let tone_a = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        1.0,
        440.0,
        440.0,
        0.4,
    ));
    let tone_b = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        1.0,
        700.0,
        700.0,
        0.4,
    ));
    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(MixerTrack::new("a", tone_a).with_fades(0.0, 1.0));
    mixer.add_track(MixerTrack::new("b", tone_b).with_fades(1.0, 0.0));
    let xfade = mixer.render_all(1.0);

    let expected_rms = 0.4 / 2.0_f64.sqrt();
    let mid_rms = rms(&xfade.left[20_000..28_000]); // around t = 0.5 s midpoint
    assert!(
        (mid_rms - expected_rms).abs() < 0.015,
        "equal-power crossfade dipped/peaked at midpoint: got {mid_rms:.4}, expected {expected_rms:.4}"
    );

    // 2. Panning: center = unity, hard left silences R, hard right silences L
    assert_eq!(pan_gains(0.0), (1.0, 1.0));
    let (ll, lr) = pan_gains(-1.0);
    assert!((ll - 1.0).abs() < 1e-6 && lr.abs() < 1e-6);
    let (rl, rr) = pan_gains(1.0);
    assert!(rl.abs() < 1e-6 && (rr - 1.0).abs() < 1e-6);

    // 3. Reverse playback flips a linear ramp from ascending to descending
    let ramp_frames = 4800usize; // 0.1 s
    let ramp_vals: Vec<f32> = (0..ramp_frames)
        .map(|i| i as f32 / ramp_frames as f32)
        .collect();
    let ramp = Arc::new(StereoAudio::new(
        ramp_vals.clone(),
        ramp_vals,
        OUTPUT_SAMPLE_RATE,
        OUTPUT_SAMPLE_RATE,
        2,
    ));
    let mut rev_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    rev_mixer.add_track(
        MixerTrack::new("ramp", ramp)
            .with_reverse(true)
            .with_duration(0.1),
    );
    let rev = rev_mixer.render_all(0.1);
    assert!(
        rev.left[100] > rev.left[rev.len() - 100],
        "reversed ramp should descend: start={}, end={}",
        rev.left[100],
        rev.left[rev.len() - 100]
    );

    // 4. Voice cleanup chain attenuates 40 Hz rumble while preserving 1 kHz speech energy
    let mut voice_chain = VoiceCleanupChain::new(OUTPUT_SAMPLE_RATE as f64, Some(-18.0));
    let mut rumble = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 40.0, 40.0, 0.2);
    let rumble_in = rms(&rumble.left[4000..]);
    voice_chain.process_block(&mut rumble.left, &mut rumble.right);
    let rumble_out = rms(&rumble.left[4000..]);
    assert!(
        linear_to_db(rumble_out / rumble_in) < -10.0,
        "voice cleanup should cut 40 Hz rumble by > 10 dB"
    );

    // 5. Gentle bus compressor reduces gain on loud signal above -6 dBFS
    let mut comp = BusCompressor::new(OUTPUT_SAMPLE_RATE as f64, BusCompressorConfig::GENTLE);
    let mut loud = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 1000.0, 1000.0, 0.9);
    let loud_in = rms(&loud.left[4000..]);
    for i in 0..loud.len() {
        let (l, r) = comp.process_sample(loud.left[i] as f64, loud.right[i] as f64);
        loud.left[i] = l as f32;
        loud.right[i] = r as f32;
    }
    let loud_out = rms(&loud.left[4000..]);
    assert!(
        loud_out < loud_in * 0.9,
        "gentle bus compressor should attenuate loud signal above threshold"
    );

    // 6. Per-line voice leveling boosts only inside the specified time window
    let voice = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        0.4,
        1000.0,
        1000.0,
        0.1,
    ));
    let mut lvl_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    lvl_mixer.add_track(
        MixerTrack::new("voice", voice).with_level_lines(vec![LevelLine {
            from: 0.2,
            to: 0.4,
            gain_db: 6.0,
        }]),
    );
    let leveled = lvl_mixer.render_all(0.4);
    let first_half = rms(&leveled.left[1000..8000]);
    let second_half = rms(&leveled.left[11_000..18_000]);
    let boost_db = linear_to_db(second_half / first_half);
    assert!(
        (boost_db - 6.0).abs() < 0.3,
        "expected +6 dB voice level boost on second half, got {boost_db:.2} dB"
    );
}

// ---------------------------------------------------------------- Waveform Peaks & Bands tests

#[test]
fn waveform_peaks_and_multiband_energy_sidecars() {
    // Opposite-phase channels (L = +sine, R = -sine) must NOT cancel waveform peaks
    let mut tone = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.5, 440.0, 440.0, 0.8);
    for s in &mut tone.right {
        *s = -*s;
    }
    let sidecar = extract_waveform_peaks_default(&tone);
    assert_eq!(sidecar.version, AUDIO_PEAK_VERSION);
    assert!(sidecar.available);
    assert!(sidecar.is_valid());
    assert_eq!(sidecar.peaks.len(), 50); // 0.5 s * 100 peaks/s
    assert!(sidecar.peaks.iter().copied().fold(0.0_f32, f32::max) >= 0.99);

    // Verify JSON sidecar compatibility & kino-audio-plan interop
    let envelope = AudioPeaksEnvelope::from_sidecar(sidecar.clone());
    let json_text = serde_json::to_string(&envelope).expect("serialize .peaks");
    assert!(json_text.contains("\"secondsPerPeak\""));
    assert!(json_text.contains("\"retryAt\":0"));
    let parsed: AudioPeaksEnvelope = serde_json::from_str(&json_text).expect("deserialize .peaks");
    assert_eq!(parsed, envelope);
    let plan_peaks = sidecar.to_plan_peaks();
    assert_eq!(plan_peaks.peaks.len(), sidecar.peaks.len());

    // Downsampling cap check
    let capped = extract_waveform_peaks(&tone, 100, 20);
    assert!(capped.peaks.len() <= 20);
    assert!(capped.is_valid());

    // Multi-band energy envelopes (.bands): 80 Hz in [0..0.33s], 1000 Hz in [0.33..0.66s], 6000 Hz in [0.66..1.0s]
    let total = OUTPUT_SAMPLE_RATE as usize;
    let third = total / 3;
    let mut left = vec![0.0_f32; total];
    for (i, sample) in left.iter_mut().enumerate() {
        let t = i as f64 / OUTPUT_SAMPLE_RATE as f64;
        let freq = if i < third {
            80.0
        } else if i < third * 2 {
            1000.0
        } else {
            6000.0
        };
        *sample = (2.0 * PI * freq * t).sin() as f32 * 0.5;
    }
    let multi = StereoAudio::new(
        left.clone(),
        left,
        OUTPUT_SAMPLE_RATE,
        OUTPUT_SAMPLE_RATE,
        2,
    );
    let bands = extract_audio_bands(&multi, LEVELS_PER_SECOND);
    assert_eq!(bands.version, AUDIO_LEVELS_VERSION);
    assert_eq!(bands.rate, LEVELS_PER_SECOND);
    assert_eq!(bands.low.len(), 30);

    // Frame 5 (~0.17s) is 80 Hz -> low dominant
    assert!(bands.low[5] > 0.9 && bands.high[5] < 0.2);
    // Frame 15 (~0.50s) is 1000 Hz -> mid dominant
    assert!(bands.mid[15] > 0.9 && bands.low[15] < 0.2);
    // Frame 25 (~0.83s) is 6000 Hz -> high dominant
    assert!(bands.high[25] > 0.9 && bands.low[25] < 0.2);
    // Band transitions create strong onset hits in mid and high
    assert!(bands.hits.mid.iter().copied().fold(0.0, f64::max) > 0.5);
    assert!(bands.hits.high.iter().copied().fold(0.0, f64::max) > 0.5);
}

// ---------------------------------------------------------------- Headless LiveAudioEngine tests (NO SOUND!)

#[test]
fn live_audio_engine_headless_clock_scrub_mute_loop_and_hotswap() {
    let tone = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        1.0,
        440.0,
        440.0,
        0.5,
    ));
    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(MixerTrack::new("tone", tone));

    let mut engine = LiveAudioEngine::new_headless(mixer);
    // Strict no-sound invariant: headless engine never opens hardware output!
    assert!(!engine.is_hardware_active());
    assert!(!engine.is_playing());
    assert_eq!(engine.current_time_seconds(), 0.0);

    let mut block = vec![0.0_f32; 4800 * 2]; // 0.1 s stereo block

    // 1. While paused, output is exact silence and clock stays at 0.0
    engine.pull_block(&mut block);
    assert_eq!(max_abs(&block), 0.0);
    assert_eq!(engine.current_time_seconds(), 0.0);

    // 2. Play advances master clock by exactly 0.1 s per 4800-frame block and renders audio
    engine.play();
    assert!(engine.is_playing());
    engine.pull_block(&mut block);
    assert!(max_abs(&block) > 0.4, "playing block should render tone");
    assert!((engine.current_time_seconds() - 0.1).abs() < 1e-6);

    // 3. Mute outputs exact silence while clock still advances accurately!
    engine.set_muted(true);
    engine.pull_block(&mut block);
    assert_eq!(max_abs(&block), 0.0, "muted output must be exact silence");
    assert!((engine.current_time_seconds() - 0.2).abs() < 1e-6);
    engine.set_muted(false);

    // 4. Instant seek updates clock cleanly with zero WAV pre-render cache
    engine.seek(0.5);
    assert!((engine.current_time_seconds() - 0.5).abs() < 1e-6);
    engine.pull_block(&mut block);
    assert!(max_abs(&block) > 0.4);
    assert!((engine.current_time_seconds() - 0.6).abs() < 1e-6);

    // 5. Loop range wraps seamlessly inside [0.2, 0.3)
    engine.set_loop_range(Some((0.2, 0.3)));
    engine.seek(0.25);
    engine.pull_block(&mut block); // advances 0.1 s across 0.3 wrap -> lands at 0.25 again
    assert!(
        (engine.current_time_seconds() - 0.25).abs() < 1e-4,
        "loop wrap expected 0.25 s, got {}",
        engine.current_time_seconds()
    );
    assert!(engine.is_playing());

    // 6. Hot-swap mixer preserves transport position
    let quiet = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        1.0,
        440.0,
        440.0,
        0.1,
    ));
    let mut new_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    new_mixer.add_track(MixerTrack::new("quiet", quiet));
    engine.replace_mixer(new_mixer);
    engine.set_loop_range(None);
    engine.pull_block(&mut block);
    assert!(max_abs(&block) <= 0.12 && max_abs(&block) > 0.05);

    // 7. Reaching end of duration auto-pauses when looping is off
    engine.seek(0.95);
    engine.pull_block(&mut block);
    assert!(!engine.is_playing());
    assert!((engine.current_time_seconds() - 1.0).abs() < 1e-6);

    let snap = engine.snapshot();
    assert!(!snap.hardware_active);
    assert_eq!(snap.underruns, 0);
    assert!(snap.callbacks_completed >= 7);
}

// ---------------------------------------------------------------- Streaming Export tests

#[test]
fn streaming_wav_export_and_ffmpeg_pipe_args() {
    let tone = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        0.25,
        660.0,
        880.0,
        0.4,
    ));
    let mut mixer = AudioMixer::default_48k();
    mixer.add_track(MixerTrack::new("tone", tone));

    // Stream directly to in-memory WAV
    let mut wav_buf = Vec::new();
    let stats = stream_mixer_to_wav(&mut mixer, 0.25, WavSampleFormat::Float32, &mut wav_buf)
        .expect("stream WAV");
    assert_eq!(stats.frames_written, 12_000);
    assert_eq!(stats.bytes_written, 44 + 12_000 * 8);
    assert!(stats.peak_linear > 0.35 && stats.peak_linear <= 0.9);

    // Decode streamed WAV back with symphonia to prove header + PCM validity
    let decoded = decode_bytes(wav_buf, Some("wav"), None).expect("decode streamed WAV");
    assert_eq!(decoded.len(), 12_000);
    assert_eq!(decoded.sample_rate, OUTPUT_SAMPLE_RATE);

    // Stream raw f32le PCM (same path used for ffmpeg stdin pipe)
    let mut raw_pcm = Vec::new();
    let pcm_stats = stream_mixer_f32le(&mut mixer, 0.25, 1024, &mut raw_pcm).expect("stream f32le");
    assert_eq!(pcm_stats.frames_written, 12_000);
    assert_eq!(raw_pcm.len(), 12_000 * 8);

    // Verify ffmpeg zero-temp-file pipe CLI args (audio-only AAC & video mux)
    let aac_opts = FfmpegAudioExportOptions::new(
        "/tmp/out.m4a",
        ExportAudioCodec::Aac { bitrate_kbps: 192 },
        1.0,
    );
    let aac_args = build_ffmpeg_pipe_args(&aac_opts, OUTPUT_SAMPLE_RATE);
    assert!(aac_args.contains(&"f32le".to_string()));
    assert!(aac_args.contains(&"pipe:0".to_string()));
    assert!(aac_args.contains(&"aac".to_string()));
    assert!(aac_args.contains(&"+faststart".to_string()));

    let mux_opts = FfmpegAudioExportOptions::new(
        "/tmp/final.mp4",
        ExportAudioCodec::Aac { bitrate_kbps: 192 },
        1.0,
    )
    .with_video_input("/tmp/video.mp4");
    let mux_args = build_ffmpeg_pipe_args(&mux_opts, OUTPUT_SAMPLE_RATE);
    assert!(mux_args.contains(&"-c:v".to_string()));
    assert!(mux_args.contains(&"copy".to_string()));
    assert!(mux_args.contains(&"1:v:0".to_string()));
    assert!(mux_args.contains(&"0:a:0".to_string()));

    let opus_opts = FfmpegAudioExportOptions::new(
        "/tmp/out.webm",
        ExportAudioCodec::Opus { bitrate_kbps: 160 },
        1.0,
    );
    let opus_args = build_ffmpeg_pipe_args(&opus_opts, OUTPUT_SAMPLE_RATE);
    assert!(opus_args.contains(&"libopus".to_string()));
}

#[test]
fn scene_mixer_evaluates_animated_volume_media_timing_and_scrub_reset() {
    let dir = std::env::temp_dir().join(format!("kino-audio-scene-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let wav_path = dir.join("bed.wav");
    let bed = synth_stereo_sine(44_100, 1.0, 500.0, 500.0, 0.5);
    write_wav_file(&wav_path, &bed, WavSampleFormat::Float32).expect("write bed.wav");

    let mut scene = kino_schema::create_scene();
    scene.name = "Audio Test".to_string();
    scene.duration = 1.0;

    let mut audio_layer = create_layer(LayerType::Audio);
    audio_layer.src = "/media/bed.wav".to_string();
    audio_layer.media_start = 0.2;
    audio_layer.media_duration = 0.6;
    audio_layer.media_offset = 0.1;
    audio_layer.media_source_duration = 1.0;
    audio_layer.volume = 1.0;
    let fade_in: Animation = serde_json::from_value(json!({
        "id": "vol-in",
        "name": "Fade in",
        "kind": "custom",
        "start": 0.2,
        "duration": 0.3,
        "easing": "linear",
        "from": { "volume": 0.0 },
        "to": { "volume": 1.0 }
    }))
    .expect("deserialize volume animation");
    audio_layer.animations.push(fade_in);
    scene.layers.push(audio_layer);

    let cache = DecodedClipCache::default_budget();
    let mut gone = create_layer(LayerType::Audio);
    (gone.name, gone.src) = ("Horn".to_string(), "/media/gone.wav".to_string());
    scene.layers.push(gone);
    let find = |src: &str| {
        let path = dir.join(src.trim_start_matches("/media/"));
        path.is_file().then_some(path)
    };
    let mix = AudioMixer::from_scene(&scene, find, &cache, MixerConfig::default());
    assert_eq!(
        mix.problems,
        ["the sound of \"Horn\" is missing: its file is gone"]
    );
    let mut mixer = mix.mixer;
    assert_eq!(mixer.tracks().len(), 1);

    let full = mixer.render_all(1.0);
    // Before media_start (0.0..0.15s) should be silent
    assert_eq!(max_abs(&full.left[0..7000]), 0.0);
    // Mid fade (0.25..0.35s) should be quieter than steady full volume (0.55..0.75s)
    let mid_fade_rms = rms(&full.left[12_000..16_800]);
    let full_rms = rms(&full.left[26_400..36_000]);
    assert!(mid_fade_rms > 0.05 && full_rms > mid_fade_rms * 1.15);
    // After media_start + media_duration (0.85..1.0s) should be silent
    assert_eq!(max_abs(&full.left[41_000..]), 0.0);

    // Pull-based scrubbing in small 256-frame blocks matches non-zero audio and resets cleanly
    let mut blk_a = vec![0.0_f32; 256 * 2];
    let mut blk_b = vec![0.0_f32; 256 * 2];
    mixer.render_block(30_000, 256, &mut blk_a);
    mixer.render_block(0, 256, &mut blk_b); // discontinuous jump back to silent start
    assert_eq!(max_abs(&blk_b), 0.0);
    assert!(max_abs(&blk_a) > 0.2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_long_clip_is_decoded_only_where_it_is_heard_and_sounds_the_same() {
    let dir = std::env::temp_dir().join(format!("kino-audio-part-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 32 s that never repeat: a sine that climbs, at 44.1 kHz so the part is resampled too.
    let wav = dir.join("film.wav");
    let rate = 44_100.0;
    let climb: Vec<f32> = (0..(rate * 32.0) as usize)
        .map(|i| i as f64 / rate)
        .map(|t| 0.4 * (2.0 * PI * (200.0 * t + 15.0 * t * t)).sin() as f32)
        .collect();
    let film = StereoAudio::new(climb.clone(), climb, 44_100, 44_100, 2);
    write_wav_file(&wav, &film, WavSampleFormat::Float32).unwrap();
    for (name, codec) in [
        ("film.m4a", "aac"),
        ("film.mp3", "libmp3lame"),
        ("film.webm", "libopus"),
    ] {
        let made = std::process::Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-y", "-i"])
            .arg(&wav)
            .args(["-c:a", codec])
            .arg(dir.join(name))
            .status()
            .expect("FFmpeg is installed");
        assert!(made.success());
    }
    for name in ["film.wav", "film.m4a", "film.mp3", "film.webm"] {
        let path = dir.join(name);
        let whole = decode_media_sound(&path, OUTPUT_SAMPLE_RATE)
            .unwrap()
            .unwrap();
        let part = crate::decode::decode_media_sound_part(&path, OUTPUT_SAMPLE_RATE, (20.0, 25.0));
        let part = part.unwrap().unwrap();
        assert_eq!(part.len(), 240_000, "{name}");
        // WebM keeps its times in whole milliseconds, so its part may sit that far off.
        let slack = if name == "film.webm" { 48 } else { 0 };
        let off = (962_400 - slack..=962_400 + slack)
            .map(|at| {
                let pairs = part.left[2_400..].iter().zip(&whole.left[at..]);
                rms(&pairs.map(|(a, b)| a - b).collect::<Vec<f32>>())
            })
            .fold(f64::MAX, f64::min);
        assert!(off < 0.02, "{name} is off by {off}");
    }

    let mut scene = kino_schema::create_scene();
    scene.duration = 6.0;
    let mut loud = create_layer(LayerType::Video);
    loud.src = "film.wav".to_string();
    (loud.media_start, loud.media_duration, loud.media_offset) = (1.0, 3.0, 21.0);
    loud.media_source_duration = 32.0;
    loud.volume = 0.8;
    let mut silent = loud.clone();
    (silent.id, silent.src, silent.volume) = ("mute".into(), "not a sound file".into(), 0.0);
    scene.layers = vec![silent, loud];
    let cache = DecodedClipCache::default_budget();
    let find = |src: &str| Some(dir.join(src));
    let mix = AudioMixer::from_scene(&scene, find, &cache, MixerConfig::default());
    assert!(
        mix.problems.is_empty(),
        "a silent clip is not opened: {:?}",
        mix.problems
    );
    assert!(
        cache.stats().current_bytes <= 10 * 48_000 * 8,
        "10 of 32 s are read"
    );
    let heard = { mix.mixer }.render_all(6.0);
    let from = (0.5 * 48_000.0) as usize;
    let whole = cache.get_or_decode(&wav).unwrap();
    let off: Vec<f32> = (0..96_000)
        .map(|i| heard.left[48_000 + from + i] - 0.8 * whole.left[21 * 48_000 + from + i])
        .collect();
    assert!(rms(&off) < 0.001, "{}", rms(&off));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn realtime_256_frame_pull_blocks_respect_limiter_ceiling() {
    let loud_a = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        0.5,
        440.0,
        440.0,
        1.5,
    ));
    let loud_b = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        0.5,
        1320.0,
        1320.0,
        1.5,
    ));
    let mut mixer = AudioMixer::default_48k();
    mixer.add_track(MixerTrack::new("a", loud_a));
    mixer.add_track(MixerTrack::new("b", loud_b));

    let total_frames = (0.5 * OUTPUT_SAMPLE_RATE as f64) as usize;
    let mut left = Vec::with_capacity(total_frames);
    let mut right = Vec::with_capacity(total_frames);
    let mut block = vec![0.0_f32; 256 * 2];
    let mut pos = 0u64;
    while (pos as usize) < total_frames {
        let n = 256.min(total_frames - pos as usize);
        mixer.render_block(pos, n, &mut block[..n * 2]);
        for i in 0..n {
            left.push(block[i * 2]);
            right.push(block[i * 2 + 1]);
        }
        pos += n as u64;
    }
    let audio = StereoAudio::new(left, right, OUTPUT_SAMPLE_RATE, OUTPUT_SAMPLE_RATE, 2);
    let report = analyze_loudness(&audio).expect("analyze realtime pulled blocks");
    let tp = report.true_peak_dbtp.expect("true peak");
    assert!(
        tp <= -1.0,
        "realtime pulled blocks exceeded -1.0 dBTP: {tp:.3}"
    );
}

#[test]
fn a_file_the_built_in_decoder_cannot_read_is_heard_through_ffmpeg() {
    let dir = std::env::temp_dir().join(format!("kino-opus-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = |name: &str, args: &[&str]| {
        let path = dir.join(name);
        let made = std::process::Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .args(args)
            .arg(&path)
            .status()
            .expect("FFmpeg is installed");
        assert!(made.success());
        path
    };
    let opus = make("tone.ogg", &["sine=440:duration=0.5", "-c:a", "libopus"]);
    let sound = decode_media_sound(&opus, 48_000).unwrap().unwrap();
    assert!(sound.left.len() > 20_000 && sound.left.iter().any(|s| s.abs() > 0.05));

    let silent = make("mute.mp4", &["color=red:s=64x64:d=0.2"]);
    assert!(decode_media_sound(&silent, 48_000).unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cut_micro_fades_eliminate_clicks_on_zero_fade_tracks() {
    // Full-scale DC-offset clip with explicit fade = 0.0 would jump from 0.0 -> 0.8 on sample 0
    // and 0.8 -> 0.0 on the last sample without automatic 15 ms equal-power micro-fades.
    let sr = OUTPUT_SAMPLE_RATE;
    let frames = sr as usize; // 1.0 s
    let dc = Arc::new(StereoAudio::new(
        vec![0.8_f32; frames],
        vec![0.8_f32; frames],
        sr,
        sr,
        2,
    ));
    let cfg = MixerConfig {
        limiter_enabled: false,
        ..Default::default()
    };
    let mut mixer = AudioMixer::new(cfg);
    mixer.add_track(
        MixerTrack::new("raw-cut", dc.clone())
            .with_start(0.1)
            .with_duration(0.5)
            .with_fades(0.0, 0.0),
    );
    let out = mixer.render_all(0.7);
    let start_idx = (0.1 * sr as f64).round() as usize;
    let end_idx = (0.6 * sr as f64).round() as usize;
    let mid_idx = (0.35 * sr as f64).round() as usize;

    // Sample right at the start boundary rises smoothly from near zero (no click jump).
    assert!(
        out.left[start_idx].abs() < 0.05,
        "expected micro-fade start near 0, got {}",
        out.left[start_idx]
    );
    // Steady middle remains at full level.
    assert!(
        (out.left[mid_idx] - 0.8).abs() < 0.02,
        "expected steady middle ~0.8, got {}",
        out.left[mid_idx]
    );
    // Sample right before the end boundary tapers down smoothly (no click drop).
    assert!(
        out.left[end_idx.saturating_sub(2)].abs() < 0.05,
        "expected micro-fade end near 0, got {}",
        out.left[end_idx.saturating_sub(2)]
    );
    // Maximum adjacent sample delta across the entire cut never jumps sharply.
    let max_step = out
        .left
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_step < 0.02, "hard click detected: max step {max_step}");

    // Short clip (< 30 ms) caps overlapping micro-fades cleanly at dur * 0.5 with finite samples.
    let mut short_mixer = AudioMixer::new(cfg);
    short_mixer.add_track(
        MixerTrack::new("short-cut", dc)
            .with_start(0.01)
            .with_duration(0.02)
            .with_fades(0.0, 0.0),
    );
    let short_out = short_mixer.render_all(0.04);
    assert!(short_out.left.iter().all(|s| s.is_finite()));
    let s_mid = (0.02 * sr as f64).round() as usize;
    let s_start = (0.01 * sr as f64).round() as usize;
    assert!(short_out.left[s_start].abs() < 0.1);
    assert!(short_out.left[s_mid] > 0.7);
}

#[test]
fn apply_true_peak_guard_clamps_overshoot_to_minus_1_dbtp() {
    let mut quiet = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 440.0, 440.0, 0.25);
    assert_eq!(
        apply_true_peak_guard(&mut quiet, TRUE_PEAK_TARGET_DBTP),
        0.0
    );

    let mut hot = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.25, 440.0, 440.0, 1.4);
    let atten_db = apply_true_peak_guard(&mut hot, TRUE_PEAK_TARGET_DBTP);
    assert!(atten_db < -1.0, "expected attenuation, got {atten_db}");
    let ceiling_lin = db_to_linear(TRUE_PEAK_TARGET_DBTP) as f32;
    let peak = max_abs(&hot.left).max(max_abs(&hot.right));
    assert!(
        peak <= ceiling_lin + 1e-5,
        "peak {peak} exceeded -1.0 dBTP ceiling {ceiling_lin}"
    );

    // Non-finite samples (NaN / Inf) are sanitized safely without returning NaN.
    let mut poisoned = synth_stereo_sine(OUTPUT_SAMPLE_RATE, 0.05, 440.0, 440.0, 1.2);
    poisoned.left[10] = f32::NAN;
    poisoned.right[20] = f32::INFINITY;
    let p_atten = apply_true_peak_guard(&mut poisoned, TRUE_PEAK_TARGET_DBTP);
    assert!(p_atten.is_finite());
    assert!(poisoned.left.iter().all(|s| s.is_finite()));
    assert!(poisoned.right.iter().all(|s| s.is_finite()));
}

#[test]
fn lossy_aac_mixer_config_uses_minus_1_6_dbtp_headroom() {
    assert_eq!(TRUE_PEAK_TARGET_DBTP, -1.0);
    assert_eq!(MixerConfig::default().limiter_ceiling_db, -1.0);
    assert_eq!(MixerConfig::for_lossy_aac().limiter_ceiling_db, -1.6);
}

// ---------------------------------------------------------------- Phase 2 Cinema Audio DSP proofs

/// Single-frequency Goertzel DFT amplitude (in linear scale) at exact frequency `freq_hz`.
fn tone_magnitude_at(samples: &[f32], sample_rate: u32, freq_hz: f64) -> f64 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let w = 2.0 * PI * freq_hz / sample_rate as f64;
    let coeff = 2.0 * w.cos();
    let mut s_prev = 0.0_f64;
    let mut s_prev2 = 0.0_f64;
    for &x in samples {
        let s = x as f64 + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    let power = s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2;
    (2.0 * power.max(0.0).sqrt()) / n as f64
}

/// Estimates the dominant sinusoidal frequency in `[min_hz, max_hz]` via coarse + fine DFT search.
fn dominant_frequency_hz(samples: &[f32], sample_rate: u32, min_hz: f64, max_hz: f64) -> f64 {
    let mut best_f = min_hz;
    let mut best_mag = -1.0_f64;
    let mut f = min_hz;
    while f <= max_hz {
        let mag = tone_magnitude_at(samples, sample_rate, f);
        if mag > best_mag {
            best_mag = mag;
            best_f = f;
        }
        f += 4.0;
    }
    let fine_lo = (best_f - 4.0).max(min_hz);
    let fine_hi = (best_f + 4.0).min(max_hz);
    let mut ff = fine_lo;
    while ff <= fine_hi {
        let mag = tone_magnitude_at(samples, sample_rate, ff);
        if mag > best_mag {
            best_mag = mag;
            best_f = ff;
        }
        ff += 0.25;
    }
    best_f
}

#[test]
fn fdn_reverb_produces_tail_ring_out_past_clip_end() {
    use kino_schema::{AudioFxRack, ReverbFx};

    let sr = OUTPUT_SAMPLE_RATE;
    let burst_s = 0.25;
    let burst = Arc::new(synth_stereo_sine(sr, burst_s, 440.0, 660.0, 0.5));

    let fx = AudioFxRack {
        reverb: Some(ReverbFx {
            mix: 0.45,
            decay_s: 1.5,
            damping: 0.3,
            pre_delay_ms: 10.0,
            room_size: 1.0,
            tail_s: Some(1.6),
        }),
        ..AudioFxRack::default()
    };

    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(MixerTrack::new("hit", Arc::clone(&burst)).with_audio_fx(fx));
    assert!(
        mixer.total_duration_seconds() >= burst_s + 1.5,
        "mixer duration must extend past clip end for reverb tail"
    );

    let out = mixer.render_all(1.5);
    // Verify valid WAV encoding (zero audible playback).
    let wav = encode_wav_bytes(&out, WavSampleFormat::Pcm16).expect("encode reverb WAV");
    assert!(wav.len() > 44);

    // Dry clip ended at 0.25 s; measure tail > 0.4 s later (0.70..0.90 s).
    let tail_start = (0.70 * sr as f64) as usize;
    let tail_end = (0.90 * sr as f64) as usize;
    let tail_rms = rms(&out.left[tail_start..tail_end]).max(rms(&out.right[tail_start..tail_end]));
    let tail_db = linear_to_db(tail_rms);
    assert!(
        tail_rms > 0.008 && tail_db > -42.0,
        "expected measurable FDN reverb tail > 0.4s after clip end, got rms={tail_rms:.5} ({tail_db:.1} dBFS)"
    );

    // Tail must decay naturally over time (0.45..0.60 s louder than 1.05..1.20 s).
    let early_rms = rms(&out.left[(0.45 * sr as f64) as usize..(0.60 * sr as f64) as usize]);
    let late_rms = rms(&out.left[(1.05 * sr as f64) as usize..(1.20 * sr as f64) as usize]);
    assert!(
        early_rms > late_rms * 1.4,
        "reverb tail should decay smoothly: early={early_rms:.5}, late={late_rms:.5}"
    );
}

#[test]
fn wsola_1_5x_preserves_440hz_fundamental_within_2_percent() {
    use kino_schema::{LayerType, MediaPitch, create_layer_with_id};

    let sr = OUTPUT_SAMPLE_RATE;
    let sine = Arc::new(synth_stereo_sine(sr, 2.0, 440.0, 440.0, 0.4));

    // 1. Direct WSOLA helper at 1.5x speed preserves 440 Hz within 2%.
    let stretched = time_stretch_wsola(&sine, 1.5);
    let mid_start = (0.2 * sr as f64) as usize;
    let mid_end = (0.9 * sr as f64) as usize;
    let wsola_freq = dominant_frequency_hz(&stretched.left[mid_start..mid_end], sr, 200.0, 900.0);
    let wsola_err_pct = ((wsola_freq - 440.0).abs() / 440.0) * 100.0;
    assert!(
        wsola_err_pct < 2.0,
        "WSOLA at 1.5x should keep 440 Hz within 2%, got {wsola_freq:.2} Hz ({wsola_err_pct:.2}% error)"
    );

    // 2. Mixer path with Layer { media_pitch: Keep } preserves 440 Hz, while Follow shifts to ~660 Hz.
    let mut keep_layer = create_layer_with_id(LayerType::Audio, "keep");
    keep_layer.media_start = 0.0;
    keep_layer.media_duration = 1.2;
    keep_layer.media_source_duration = 2.0;
    keep_layer.media_speed = Some(1.5);
    keep_layer.media_pitch = Some(MediaPitch::Keep);
    let keep_range = kino_anim::media_playback_range(&keep_layer, 1.5).unwrap();

    let mut keep_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    keep_mixer.add_track(MixerTrack::from_layer(
        keep_layer,
        keep_range,
        Arc::clone(&sine),
        sr,
    ));
    let keep_out = keep_mixer.render_all(1.2);
    let keep_freq = dominant_frequency_hz(&keep_out.left[mid_start..mid_end], sr, 200.0, 900.0);
    assert!(
        ((keep_freq - 440.0).abs() / 440.0) < 0.02,
        "MediaPitch::Keep at 1.5x should keep 440 Hz within 2%, got {keep_freq:.2} Hz"
    );

    let mut follow_layer = create_layer_with_id(LayerType::Audio, "follow");
    follow_layer.media_start = 0.0;
    follow_layer.media_duration = 1.2;
    follow_layer.media_source_duration = 2.0;
    follow_layer.media_speed = Some(1.5);
    follow_layer.media_pitch = Some(MediaPitch::Follow);
    let follow_range = kino_anim::media_playback_range(&follow_layer, 1.5).unwrap();

    let mut follow_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    follow_mixer.add_track(MixerTrack::from_layer(follow_layer, follow_range, sine, sr));
    let follow_out = follow_mixer.render_all(1.2);
    let follow_freq = dominant_frequency_hz(&follow_out.left[mid_start..mid_end], sr, 200.0, 900.0);
    assert!(
        (follow_freq - 660.0).abs() < 15.0,
        "MediaPitch::Follow at 1.5x should shift 440 Hz near 660 Hz, got {follow_freq:.2} Hz"
    );
}

#[test]
fn dynamic_midrange_sidechain_ducks_2khz_and_keeps_80hz_bass() {
    use kino_schema::{AudioFxRack, SidechainDuckFx};

    let sr = OUTPUT_SAMPLE_RATE;
    let dur_s = 2.0;
    let frames = (dur_s * sr as f64) as usize;

    // Music bed: 80 Hz sub-bass + 2000 Hz midrange harmonic.
    let mut music_l = Vec::with_capacity(frames);
    let mut music_r = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / sr as f64;
        let bass = 0.35 * (2.0 * PI * 80.0 * t).sin();
        let mid = 0.35 * (2.0 * PI * 2000.0 * t).sin();
        let s = (bass + mid) as f32;
        music_l.push(s);
        music_r.push(s);
    }
    let music = Arc::new(StereoAudio::new(music_l, music_r, sr, sr, 2));

    // Voice trigger active from 0.6s to 1.4s at 440 Hz (orthogonal to 80 Hz and 2000 Hz).
    let voice = Arc::new(synth_stereo_sine(sr, 0.8, 440.0, 440.0, 0.4));

    let sc_fx = AudioFxRack {
        sidechain: Some(SidechainDuckFx {
            source_layer_id: Some("voice".to_string()),
            threshold_db: -24.0,
            ratio: 6.0,
            attack_ms: 8.0,
            release_ms: 100.0,
            max_reduction_db: 10.0,
            midrange_only: true,
            mid_low_hz: 1000.0,
            mid_high_hz: 4000.0,
            fullband_mix: 0.0,
        }),
        ..AudioFxRack::default()
    };

    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(
        MixerTrack::new("voice", voice)
            .with_id("voice")
            .with_start(0.6)
            .with_duration(0.8)
            .with_voice_trigger(true),
    );
    mixer.add_track(
        MixerTrack::new("music", music)
            .with_id("music")
            .with_duration(dur_s)
            .with_audio_fx(sc_fx),
    );

    let out = mixer.render_all(dur_s);
    // Use exact 0.25s analysis windows (exact integer cycles of 80 Hz, 440 Hz, and 2000 Hz).
    let pre_start = (0.15 * sr as f64) as usize;
    let pre_end = (0.40 * sr as f64) as usize;
    let duck_start = (0.85 * sr as f64) as usize;
    let duck_end = (1.10 * sr as f64) as usize;

    let mid_before = tone_magnitude_at(&out.left[pre_start..pre_end], sr, 2000.0);
    let mid_during = tone_magnitude_at(&out.left[duck_start..duck_end], sr, 2000.0);
    let mid_drop_db = linear_to_db(mid_before / mid_during.max(1e-9));

    let bass_before = tone_magnitude_at(&out.left[pre_start..pre_end], sr, 80.0);
    let bass_during = tone_magnitude_at(&out.left[duck_start..duck_end], sr, 80.0);
    let bass_delta_db = linear_to_db(bass_before / bass_during.max(1e-9)).abs();

    assert!(
        mid_drop_db >= 4.0,
        "expected dynamic midrange ducking to cut 2 kHz by >= 4 dB during voice, got {mid_drop_db:.2} dB"
    );
    assert!(
        bass_delta_db <= 1.5,
        "expected 80 Hz sub-bass to remain within 1.5 dB during midrange ducking, got {bass_delta_db:.2} dB"
    );
}

#[test]
fn jl_cut_audio_lead_and_trail_shift_playback_window() {
    use kino_schema::{LayerType, create_layer_with_id, create_scene_with_id};

    let sr = OUTPUT_SAMPLE_RATE;
    let src_audio = synth_stereo_sine(sr, 4.0, 440.0, 440.0, 0.5);
    let tmp_wav =
        std::env::temp_dir().join(format!("kino-jl-cut-proof-{}.wav", std::process::id()));
    write_wav_file(&tmp_wav, &src_audio, WavSampleFormat::Pcm16).expect("write temp WAV");

    let mut scene = create_scene_with_id("jl-scene");
    scene.duration = 3.5;

    let mut video = create_layer_with_id(LayerType::Video, "shot-a");
    video.name = "Shot A".to_string();
    video.src = "shot-a.wav".to_string();
    video.media_start = 1.0;
    video.media_duration = 1.0;
    video.media_offset = 1.0;
    video.media_source_duration = 4.0;
    video.audio_lead_s = 0.5; // J-cut: audio starts at 0.5s (0.5s before video start at 1.0s)
    video.audio_trail_s = 0.4; // L-cut: audio trails to 2.4s (0.4s past video end at 2.0s)
    scene.layers.push(video);

    let cache = DecodedClipCache::default();
    let mut scene_mix = AudioMixer::from_scene(
        &scene,
        |_| Some(tmp_wav.clone()),
        &cache,
        MixerConfig {
            limiter_enabled: false,
            ..MixerConfig::default()
        },
    );
    assert!(scene_mix.problems.is_empty());
    let rendered = scene_mix.mixer.render_all(3.2);
    let _ = std::fs::remove_file(&tmp_wav);

    let before_lead = rms(&rendered.left[(0.10 * sr as f64) as usize..(0.35 * sr as f64) as usize]);
    let during_j_lead =
        rms(&rendered.left[(0.58 * sr as f64) as usize..(0.92 * sr as f64) as usize]);
    let during_l_trail =
        rms(&rendered.left[(2.05 * sr as f64) as usize..(2.28 * sr as f64) as usize]);
    let after_trail = rms(&rendered.left[(2.55 * sr as f64) as usize..(2.85 * sr as f64) as usize]);

    assert!(
        before_lead < 1e-4,
        "audio must be silent before J-cut lead, got {before_lead:.5}"
    );
    assert!(
        during_j_lead > 0.2,
        "J-cut audioLead=0.5 must produce strong audio energy 0.5s before video start, got {during_j_lead:.5}"
    );
    assert!(
        during_l_trail > 0.1,
        "L-cut audioTrail=0.4 must produce audio energy past video end, got {during_l_trail:.5}"
    );
    assert!(
        after_trail < 1e-4,
        "audio must end cleanly after L-cut trail, got {after_trail:.5}"
    );
}

#[test]
fn cinema_dsp_rack_eq_ping_pong_delay_saturation_transient_and_width() {
    use kino_schema::{
        AudioFxRack, DelayFx, EqBand, ParametricEq4, SaturationFx, TransientShaperFx,
    };

    let sr = OUTPUT_SAMPLE_RATE;

    // 1. 4-band parametric EQ: +6 dB low shelf at 100 Hz, -6 dB bell at 2500 Hz.
    let mut eq = ParametricEq4Processor::new(
        sr as f64,
        ParametricEq4 {
            low_shelf: EqBand {
                freq_hz: 100.0,
                gain_db: 6.0,
                q: std::f64::consts::FRAC_1_SQRT_2,
            },
            high_mid: EqBand {
                freq_hz: 2500.0,
                gain_db: -6.0,
                q: 1.5,
            },
            ..ParametricEq4::default()
        },
    );
    let mut low_sig = synth_stereo_sine(sr, 0.3, 60.0, 60.0, 0.25);
    let low_in = rms(&low_sig.left[4000..]);
    eq.process_block(&mut low_sig.left, &mut low_sig.right);
    let low_boost_db = linear_to_db(rms(&low_sig.left[4000..]) / low_in);
    assert!(
        low_boost_db > 3.5,
        "low shelf should boost 60 Hz, got {low_boost_db:.2} dB"
    );

    eq.reset();
    let mut mid_sig = synth_stereo_sine(sr, 0.3, 2500.0, 2500.0, 0.25);
    let mid_in = rms(&mid_sig.left[4000..]);
    eq.process_block(&mut mid_sig.left, &mut mid_sig.right);
    let mid_cut_db = linear_to_db(rms(&mid_sig.left[4000..]) / mid_in);
    assert!(
        mid_cut_db < -4.5,
        "high-mid bell should cut 2500 Hz, got {mid_cut_db:.2} dB"
    );

    // 2. Tempo-synced ping-pong stereo delay (1/2 beat @ 120 BPM = 250 ms) rings out past clip end.
    let click_burst = Arc::new(synth_stereo_sine(sr, 0.08, 1000.0, 1000.0, 0.5));
    let mut delay_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    delay_mixer.add_track(
        MixerTrack::new("ping", click_burst).with_audio_fx(AudioFxRack {
            delay: Some(DelayFx {
                mix: 0.5,
                time_ms: None,
                beats: Some(0.5),
                bpm: Some(120.0),
                feedback: 0.6,
                ping_pong: true,
                tone_hz: Some(4000.0),
                tail_s: Some(1.0),
            }),
            ..AudioFxRack::default()
        }),
    );
    let delayed = delay_mixer.render_all(0.9);
    // Repeat 1 at t = 0.25..0.33s should hit Left louder than Right (ping-pong!).
    let rep1_l = rms(&delayed.left[(0.26 * sr as f64) as usize..(0.32 * sr as f64) as usize]);
    let rep1_r = rms(&delayed.right[(0.26 * sr as f64) as usize..(0.32 * sr as f64) as usize]);
    // Repeat 2 at t = 0.50..0.58s should hit Right louder than Left!
    let rep2_l = rms(&delayed.left[(0.51 * sr as f64) as usize..(0.57 * sr as f64) as usize]);
    let rep2_r = rms(&delayed.right[(0.51 * sr as f64) as usize..(0.57 * sr as f64) as usize]);
    assert!(
        rep1_l > 0.05 && rep1_l > rep1_r * 3.0,
        "ping-pong repeat 1 should land on L: L={rep1_l:.4}, R={rep1_r:.4}"
    );
    assert!(
        rep2_r > 0.02 && rep2_r > rep2_l * 3.0,
        "ping-pong repeat 2 should bounce to R: L={rep2_l:.4}, R={rep2_r:.4}"
    );

    // 3. Saturation adds odd-harmonic warmth (3rd harmonic at 300 Hz from 100 Hz sine).
    let mut sat = SaturationProcessor::new(
        sr as f64,
        SaturationFx {
            drive: 0.8,
            mix: 1.0,
            tone_hz: None,
        },
    );
    let mut pure = synth_stereo_sine(sr, 0.25, 100.0, 100.0, 0.6);
    sat.process_block(&mut pure.left, &mut pure.right);
    let h3 = tone_magnitude_at(&pure.left[1200..], sr, 300.0);
    assert!(
        h3 > 0.03,
        "saturation should generate 3rd harmonic, got {h3:.5}"
    );

    // 4. Transient shaper boosts onset peak when attack > 0.
    let mut tr = TransientShaper::new(
        sr as f64,
        TransientShaperFx {
            attack: 0.9,
            sustain: 0.0,
        },
    );
    let mut impulse_l = vec![0.0_f32; 4800];
    for sample in &mut impulse_l[1000..1480] {
        *sample = 0.5;
    }
    let mut impulse_r = impulse_l.clone();
    tr.process_block(&mut impulse_l, &mut impulse_r);
    assert!(
        max_abs(&impulse_l[1000..1480]) > 0.55,
        "positive transient attack should boost onset above 0.5"
    );

    // 5. Stereo width 0.0 collapses stereo difference to mono.
    let mut wide = synth_stereo_sine(sr, 0.1, 440.0, 880.0, 0.4);
    StereoWidthProcessor::new(0.0).process_block(&mut wide.left, &mut wide.right);
    let max_diff = wide
        .left
        .iter()
        .zip(wide.right.iter())
        .map(|(l, r)| (l - r).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_diff < 1e-6,
        "width 0.0 must be exact mono, diff={max_diff}"
    );
}

#[test]
fn stem_mix_drum_dropout_mutes_drums_cleanly_while_bass_stays_full() {
    let sr = OUTPUT_SAMPLE_RATE;
    let duration_s = 3.0;
    let vocals = synth_stereo_sine(sr, duration_s, 2000.0, 2000.0, 0.15);
    let drums = synth_stereo_sine(sr, duration_s, 500.0, 500.0, 0.20);
    let bass = synth_stereo_sine(sr, duration_s, 80.0, 80.0, 0.20);
    let other = synth_stereo_sine(sr, duration_s, 900.0, 900.0, 0.15);
    let dummy_mix = Arc::new(StereoAudio::silence((sr as f64 * duration_s) as usize, sr));

    // Roundtrip the 4 stems through WAV files to prove the Layer-3 ExternalStemBuffers::from_paths path.
    let tmp = std::env::temp_dir().join(format!("kino-audio-stem-dropout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("create temp stem dir");
    let p_voc = tmp.join("vocals.wav");
    let p_drm = tmp.join("drums.wav");
    let p_bas = tmp.join("bass.wav");
    let p_oth = tmp.join("other.wav");
    write_wav_file(&p_voc, &vocals, WavSampleFormat::Pcm16).expect("write vocals wav");
    write_wav_file(&p_drm, &drums, WavSampleFormat::Pcm16).expect("write drums wav");
    write_wav_file(&p_bas, &bass, WavSampleFormat::Pcm16).expect("write bass wav");
    write_wav_file(&p_oth, &other, WavSampleFormat::Pcm16).expect("write other wav");

    let cache = DecodedClipCache::default();
    let stems = ExternalStemBuffers::from_paths(&p_voc, &p_drm, &p_bas, &p_oth, &cache)
        .expect("decode external stem buffers");
    let _ = std::fs::remove_dir_all(&tmp);

    // Plan a 2-beat pre-drop drum dropout ending at t = 2.0s at 120 BPM => [1.0, 2.0].
    let dropout = kino_audio_plan::plan_drum_dropout_before_drop(2.0, 2.0, 120.0, 0.0)
        .expect("plan dropout window");
    assert!((dropout.0 - 1.0).abs() < 1e-6 && (dropout.1 - 2.0).abs() < 1e-6);

    let spec = kino_schema::StemMixSpec {
        drum_dropout_windows: vec![dropout],
        ..Default::default()
    };

    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(
        MixerTrack::new("music", dummy_mix)
            .with_stems(stems)
            .with_stem_mix(spec),
    );

    let rendered = mixer.render_all(duration_s);
    let idx = |t: f64| (t * sr as f64) as usize;

    let drums_before = tone_magnitude_at(&rendered.left[idx(0.2)..idx(0.8)], sr, 500.0);
    let drums_during = tone_magnitude_at(&rendered.left[idx(1.1)..idx(1.9)], sr, 500.0);
    let drums_after = tone_magnitude_at(&rendered.left[idx(2.2)..idx(2.8)], sr, 500.0);
    let drum_attenuation_db = linear_to_db(drums_before / drums_during.max(1e-9));

    let bass_before = tone_magnitude_at(&rendered.left[idx(0.2)..idx(0.8)], sr, 80.0);
    let bass_during = tone_magnitude_at(&rendered.left[idx(1.1)..idx(1.9)], sr, 80.0);
    let bass_delta_db = linear_to_db(bass_during / bass_before.max(1e-9)).abs();

    assert!(
        drum_attenuation_db >= 20.0,
        "drum dropout window [1.0, 2.0] must attenuate drums by >= 20 dB: got {drum_attenuation_db:.2} dB (before={drums_before:.5}, during={drums_during:.6})"
    );
    assert!(
        drums_after > drums_before * 0.9,
        "drums must return cleanly after dropout window: before={drums_before:.5}, after={drums_after:.5}"
    );
    assert!(
        bass_delta_db <= 0.5,
        "bass stem must stay within 0.5 dB during drum dropout: delta={bass_delta_db:.3} dB"
    );

    // Verify smooth 15 ms micro-crossfade boundary (zero hard-cut sample step click).
    let env_start = drum_dropout_envelope(1.0, &[dropout]);
    let env_mid_fade = drum_dropout_envelope(1.0075, &[dropout]);
    let env_inside = drum_dropout_envelope(1.02, &[dropout]);
    assert!((env_start - 1.0).abs() < 1e-6);
    assert!((env_mid_fade - 0.5).abs() < 1e-3);
    assert!(env_inside.abs() < 1e-6);
}

#[test]
fn stem_mix_vocal_only_ducking_attenuates_song_vocals_while_preserving_drums_and_bass() {
    let sr = OUTPUT_SAMPLE_RATE;
    let duration_s = 3.0;
    let vocals = Arc::new(synth_stereo_sine(sr, duration_s, 2000.0, 2000.0, 0.20));
    let drums = Arc::new(synth_stereo_sine(sr, duration_s, 500.0, 500.0, 0.20));
    let bass = Arc::new(synth_stereo_sine(sr, duration_s, 80.0, 80.0, 0.20));
    let other = Arc::new(synth_stereo_sine(sr, duration_s, 900.0, 900.0, 0.15));
    let dummy_mix = Arc::new(StereoAudio::silence((sr as f64 * duration_s) as usize, sr));

    let stems = ExternalStemBuffers::new(vocals, drums, bass, other);
    let plan = kino_audio_plan::plan_stem_mix(&kino_audio_plan::StemMixPlanInput {
        has_voiceover: true,
        scene_duration_s: duration_s,
        ..Default::default()
    })
    .expect("plan stem mix with voiceover");
    assert!(plan.spec.duck_vocals_under_voice_db >= 10.0);

    // Voiceover track active on [1.0, 2.0] at 300 Hz (disjoint from stem probe frequencies).
    let vo_audio = Arc::new(synth_stereo_sine(sr, 1.0, 300.0, 300.0, 0.30));

    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(
        MixerTrack::new("voiceover", vo_audio)
            .with_start(1.0)
            .with_voice_trigger(true),
    );
    mixer.add_track(
        MixerTrack::new("music", dummy_mix)
            .with_stems(stems)
            .with_stem_mix(plan.spec),
    );

    let rendered = mixer.render_all(duration_s);
    let idx = |t: f64| (t * sr as f64) as usize;

    let voc_before = tone_magnitude_at(&rendered.left[idx(0.2)..idx(0.8)], sr, 2000.0);
    let voc_during = tone_magnitude_at(&rendered.left[idx(1.2)..idx(1.8)], sr, 2000.0);
    let voc_after = tone_magnitude_at(&rendered.left[idx(2.4)..idx(2.9)], sr, 2000.0);
    let voc_duck_db = linear_to_db(voc_before / voc_during.max(1e-9));

    let drums_before = tone_magnitude_at(&rendered.left[idx(0.2)..idx(0.8)], sr, 500.0);
    let drums_during = tone_magnitude_at(&rendered.left[idx(1.2)..idx(1.8)], sr, 500.0);
    let drums_delta_db = linear_to_db(drums_during / drums_before.max(1e-9)).abs();

    let bass_before = tone_magnitude_at(&rendered.left[idx(0.2)..idx(0.8)], sr, 80.0);
    let bass_during = tone_magnitude_at(&rendered.left[idx(1.2)..idx(1.8)], sr, 80.0);
    let bass_delta_db = linear_to_db(bass_during / bass_before.max(1e-9)).abs();

    assert!(
        voc_duck_db >= 6.0,
        "vocal-only ducking must attenuate song vocals by >= 6 dB during voiceover: got {voc_duck_db:.2} dB (before={voc_before:.5}, during={voc_during:.5})"
    );
    assert!(
        voc_after > voc_before * 0.85,
        "song vocals must recover smoothly after voiceover ends: before={voc_before:.5}, after={voc_after:.5}"
    );
    assert!(
        drums_delta_db <= 0.5,
        "drums must remain within 0.5 dB during vocal-only ducking: delta={drums_delta_db:.3} dB"
    );
    assert!(
        bass_delta_db <= 0.5,
        "bass must remain within 0.5 dB during vocal-only ducking: delta={bass_delta_db:.3} dB"
    );
}

#[test]
fn live_audio_seek_declicks_and_rapid_scrub_ducks_then_recovers() {
    // Use a constant-amplitude DC-free square-ish high-energy tone (or 440 Hz sine at 0.8)
    // and seek directly to an opposite-phase point so an unsmoothed cut jumps by > 1.0.
    let tone = Arc::new(synth_stereo_sine(
        OUTPUT_SAMPLE_RATE,
        2.0,
        440.0,
        440.0,
        0.8,
    ));
    let mut mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    mixer.add_track(MixerTrack::new("tone", tone));

    let mut engine = LiveAudioEngine::new_headless(mixer);
    engine.play();

    // 1. Single seek: play steady audio until we stop near a positive peak, then seek to
    // a negative peak (~half cycle = 1/880 s offset from a peak).
    let mut steady = vec![0.0_f32; 4800 * 2]; // 100ms
    engine.pull_block(&mut steady);
    let mut seek_to_opp = vec![0.0_f32; 27 * 2]; // small advance to move toward peak
    let mut prev_l = steady[steady.len() - 2];
    for _ in 0..8 {
        if prev_l.abs() > 0.5 {
            break;
        }
        engine.pull_block(&mut seek_to_opp);
        prev_l = seek_to_opp[seek_to_opp.len() - 2];
    }
    assert!(
        prev_l.abs() > 0.5,
        "expected non-zero pre-seek sample, got {prev_l}"
    );

    // Shift by half a period at 440 Hz so the raw target waveform is opposite polarity.
    let target_s = engine.current_time_seconds() + 0.5 / 440.0;
    engine.seek(target_s);
    let mut after_seek = vec![0.0_f32; 4800 * 2]; // 100ms
    engine.pull_block(&mut after_seek);

    // Boundary sample jump must be smoothly bounded (zero hard discontinuity).
    let first_l = after_seek[0];
    let boundary_jump = (first_l - prev_l).abs();
    assert!(
        boundary_jump < 0.05,
        "expected smooth de-click at seek boundary: prev_l={prev_l:.4}, first_l={first_l:.4}, jump={boundary_jump:.4}"
    );
    // Steady audio after the 8ms de-click fade recovers well above 0.4 inside 0.1s.
    assert!(
        max_abs(&after_seek[480 * 2..]) > 0.4,
        "single seek must reach full level (> 0.4) within 0.1s"
    );

    // 2. Rapid repeated seeks every 10ms (480 frames) duck smoothly toward silence.
    let mut scrub_block = vec![0.0_f32; 480 * 2];
    let mut last_scrub_peak = 1.0_f32;
    for i in 0..10 {
        let pos = 0.2 + (i as f64) * 0.07;
        engine.seek(pos);
        engine.pull_block(&mut scrub_block);
        last_scrub_peak = max_abs(&scrub_block);
    }
    assert!(
        last_scrub_peak < 0.01,
        "rapid 10ms seeks should duck audio toward silence, got peak {last_scrub_peak:.5}"
    );

    // 3. Once seeking stops for > 80ms, output recovers cleanly back to full amplitude.
    let mut recover_hold = vec![0.0_f32; 4320 * 2]; // 90ms (65ms hold + 12ms ramp + margin)
    engine.pull_block(&mut recover_hold);
    let mut full_again = vec![0.0_f32; 480 * 2]; // next 10ms at steady gain
    engine.pull_block(&mut full_again);
    let recovered_peak = max_abs(&full_again);
    assert!(
        recovered_peak > 0.7,
        "audio must recover to full amplitude after seeks stop > 80ms, got {recovered_peak:.4}"
    );
}
