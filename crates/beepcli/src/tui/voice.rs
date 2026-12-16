//! Voice notes: waveforms computed with ffmpeg, and their bars.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::media;

/// Levels kept per waveform; bars are taken from them.
const POINTS: usize = 100;
/// Sample rate the audio is decoded at: enough for the loudness.
const RATE: u32 = 4000;
const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

#[derive(Debug, Clone, PartialEq)]
pub struct Waveform {
    /// Loudness from 0 to 1, from the start to the end.
    pub levels: Vec<f32>,
    /// In seconds.
    pub duration: f64,
}

/// The waveform of an audio file, or `None` without ffmpeg or if the file cannot be decoded.
pub fn decode(path: &Path) -> Option<Waveform> {
    let ffmpeg = media::find_program("ffmpeg")?;
    let output = Command::new(ffmpeg)
        .args(["-v", "quiet", "-nostdin", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let samples: Vec<i16> = (output.stdout.chunks_exact(2))
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    from_samples(&samples, RATE)
}

/// Loudness (RMS) of [`POINTS`] slices of mono samples, scaled so the loudest is 1.
fn from_samples(samples: &[i16], rate: u32) -> Option<Waveform> {
    if samples.is_empty() {
        return None;
    }
    let n = POINTS.min(samples.len());
    let mut levels: Vec<f32> = (0..n)
        .map(|i| {
            let slice = &samples[i * samples.len() / n..(i + 1) * samples.len() / n];
            let sum: f64 = slice.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
            (sum / slice.len() as f64).sqrt() as f32
        })
        .collect();
    let max = levels.iter().copied().fold(0.0, f32::max);
    if max > 0.0 {
        levels.iter_mut().for_each(|l| *l /= max);
    }
    Some(Waveform {
        levels,
        duration: samples.len() as f64 / f64::from(rate),
    })
}

/// Number of bars for a voice note: longer notes get a longer waveform.
pub fn width(duration: Option<f64>, max: usize) -> usize {
    let n = duration.map_or(24, |d| (d * 1.5).round() as usize);
    n.clamp(12, 40).min(max)
}

/// `n` bars, each the loudest point of its part of the waveform; flat without one.
pub fn bars(wave: Option<&Waveform>, n: usize) -> String {
    let Some(levels) = wave.map(|w| &w.levels).filter(|l| !l.is_empty()) else {
        return BARS[0].to_string().repeat(n);
    };
    (0..n)
        .map(|i| {
            let start = i * levels.len() / n;
            let end = ((i + 1) * levels.len() / n).clamp(start + 1, levels.len());
            let level = levels[start..end].iter().copied().fold(0.0, f32::max);
            BARS[(level * 7.0).round().clamp(0.0, 7.0) as usize]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_loudness() {
        // One second of silence, then one second loud.
        let samples: Vec<i16> = (0..8000)
            .map(|i| if i < 4000 { 0 } else { 8000 * (i % 2 * 2 - 1) })
            .collect();
        let wave = from_samples(&samples, 4000).unwrap();
        assert_eq!(wave.duration, 2.0);
        assert_eq!(wave.levels.len(), POINTS);
        assert_eq!((wave.levels[0], wave.levels[99]), (0.0, 1.0));
        assert_eq!(bars(Some(&wave), 4), "▁▁██");
        // More bars than points.
        let short = from_samples(&[0, 100, 0], 4000).unwrap();
        assert_eq!(bars(Some(&short), 6), "▁▁██▁▁");
        assert_eq!(bars(None, 3), "▁▁▁");
        assert_eq!(from_samples(&[], 4000), None);
    }

    #[test]
    fn width_grows_with_the_duration() {
        assert_eq!(width(Some(3.0), 80), 12);
        assert_eq!(width(Some(20.0), 80), 30);
        assert_eq!(width(Some(600.0), 80), 40);
        assert_eq!(width(None, 80), 24);
        assert_eq!(width(Some(20.0), 10), 10);
    }
}
