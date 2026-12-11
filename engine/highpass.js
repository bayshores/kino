// The high-pass filter on a video or audio layer's sound (layer.highpass, and Highpass animations).
// The cutoff is in Hz: sound below it is turned down, so a high cutoff thins the sound out (the
// bass goes). 0 (or no highpass at all) means off. A cutoff at HIGHPASS_OPEN or below is fully
// open and also plays the sound unfiltered. It is the mirror of lowpass.js: export and the
// dashboard's mix apply it with FFmpeg's highpass filter (backend/lowpass-track.mjs);
// animation.js highpassSampler gives the cutoff over time.
export const HIGHPASS_MIN = 20;
export const HIGHPASS_MAX = 20_000;
export const HIGHPASS_OPEN = HIGHPASS_MIN;
