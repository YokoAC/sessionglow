//! Short notification sounds, synthesised here so the app ships no audio files, and
//! the user's own files. Playing them is the shell's job; this module only makes the
//! WAV bytes and keeps the files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::session::State;

/// The sound a state plays when the outputs switch to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sound {
    #[default]
    None,
    /// One glassy bell note.
    Ping,
    /// Three rising vibraphone notes that ring together.
    Chime,
    /// A rising two-note bell call, played twice.
    Alert,
    /// Two warm wooden notes, falling.
    Marimba,
    /// A soft chord that swells and fades.
    Glow,
    /// A file the user chose (`own_file`).
    Own,
}

/// Larger than any notification sound; keeps whole albums out of the settings folder.
const MAX_BYTES: u64 = 10 * 1024 * 1024;

const FORMATS: [&str; 2] = ["wav", "mp3"];

/// Where the copy of a state's own sound is. `name` is the chosen file's name: only
/// its ending counts, so nothing in the config can point elsewhere.
pub fn own_file(dir: &Path, state: State, name: &str) -> Option<PathBuf> {
    let ending = Path::new(name).extension()?.to_str()?.to_lowercase();
    let known = FORMATS.contains(&ending.as_str());
    known.then(|| dir.join(format!("{}.{ending}", state.as_str())))
}

/// Copy the user's file into `dir`, so moving or deleting the original does no harm.
/// Returns its name, for `StateSettings::sound_file`.
pub fn adopt(dir: &Path, state: State, file: &Path) -> Result<String, String> {
    let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let copy = own_file(dir, state, name).ok_or("Choose a WAV or MP3 file.")?;
    let unreadable = |e| format!("The file could not be copied: {e}");
    if std::fs::metadata(file).map_err(unreadable)?.len() > MAX_BYTES {
        return Err("This file is larger than 10 MB. Choose a shorter sound.".into());
    }
    let bytes = std::fs::read(file).map_err(unreadable)?;
    forget(dir, state);
    crate::config::write_private(&copy, &bytes).map_err(unreadable)?;
    Ok(name.to_owned())
}

/// Delete the copy of a state's own sound, if there is one.
pub fn forget(dir: &Path, state: State) {
    for ending in FORMATS {
        let _ = std::fs::remove_file(dir.join(format!("{}.{ending}", state.as_str())));
    }
}

const RATE: u32 = 44_100;

/// One partial of a voice: frequency ratio, level, decay time in seconds.
type Partial = (f64, f64, f64);

/// A timbre: seconds of attack, and partials that each die away at their own rate.
type Voice = (f64, &'static [Partial]);

// Free-bar ratios (glockenspiel): bright, the upper partials gone within a blink.
const GLASS: Voice = (
    0.004,
    &[(1.0, 1.0, 0.28), (2.76, 0.2, 0.1), (5.4, 0.06, 0.035)],
);
// Tuned bar with a resonator (vibraphone): mellow and long.
const VIBES: Voice = (
    0.005,
    &[
        (1.0, 1.0, 0.36),
        (2.0, 0.1, 0.22),
        (4.0, 0.16, 0.1),
        (10.0, 0.025, 0.03),
    ],
);
// Marimba bar: the same tuning, but dry and short.
const WOOD: Voice = (
    0.003,
    &[(1.0, 1.0, 0.15), (4.0, 0.3, 0.045), (9.2, 0.07, 0.012)],
);
// No mallet at all: a slow swell.
const PAD: Voice = (
    0.2,
    &[(1.0, 1.0, 0.3), (2.0, 0.18, 0.22), (3.0, 0.05, 0.15)],
);

/// A note: frequency in Hz, start in seconds, level.
type Note = (f64, f64, f64);

impl Sound {
    /// Every sound made here, in the order the settings offer them.
    pub const AUDIBLE: [Sound; 5] = [
        Sound::Ping,
        Sound::Chime,
        Sound::Alert,
        Sound::Marimba,
        Sound::Glow,
    ];

    /// Voice, length in seconds, peak level (1.0 = full scale) and notes.
    fn score(self) -> Option<(Voice, f64, f64, &'static [Note])> {
        Some(match self {
            Sound::None | Sound::Own => return None,
            // E6 over a quiet E5.
            Sound::Ping => (GLASS, 0.9, 0.4, &[(1318.51, 0.0, 1.0), (659.26, 0.0, 0.35)]),
            // D major, rising: D5, F#5, A5.
            Sound::Chime => (
                VIBES,
                1.15,
                0.4,
                &[(587.33, 0.0, 0.8), (739.99, 0.12, 0.9), (880.0, 0.24, 1.0)],
            ),
            // A5 up a fourth to D6, then once more, softer: a call, not a buzzer.
            Sound::Alert => (
                GLASS,
                1.2,
                0.45,
                &[
                    (880.0, 0.0, 1.0),
                    (1174.66, 0.11, 1.0),
                    (880.0, 0.36, 0.65),
                    (1174.66, 0.47, 0.65),
                ],
            ),
            // G5 down a fifth to C5.
            Sound::Marimba => (WOOD, 0.75, 0.45, &[(783.99, 0.0, 0.9), (523.25, 0.15, 1.0)]),
            // Stacked fifths: A4, E5, B5.
            Sound::Glow => (
                PAD,
                1.2,
                0.3,
                &[(440.0, 0.0, 1.0), (659.26, 0.07, 0.7), (987.77, 0.14, 0.45)],
            ),
        })
    }

    /// The sound as a 16-bit mono WAV file; `None` for no sound or the user's own.
    pub fn wav(self) -> Option<Vec<u8>> {
        use std::f64::consts::{PI, TAU};
        let ((attack, partials), seconds, peak, notes) = self.score()?;
        let rate = f64::from(RATE);
        let mut wave = vec![0.0f64; (seconds * rate) as usize];
        for (i, out) in wave.iter_mut().enumerate() {
            let t = i as f64 / rate;
            for &(freq, start, level) in notes.iter().filter(|n| t >= n.1) {
                let at = t - start;
                // A rounded attack: no click, and no corner either.
                let rise = 0.5 - 0.5 * (PI * (at / attack).min(1.0)).cos();
                for &(ratio, amount, decay) in partials {
                    let phase = TAU * freq * ratio * at;
                    // A second, quieter string a hair sharp: the tone shimmers instead of standing still.
                    let tone = phase.sin() + 0.3 * (phase * 1.002).sin();
                    *out += level * amount * rise * (-at / decay).exp() * tone;
                }
            }
            // The last 150 ms fade to true silence, so nothing is cut off.
            let left = (seconds - t) / 0.15;
            *out *= 0.5 - 0.5 * (PI * left.min(1.0)).cos();
        }
        let loudest = wave.iter().fold(0.0f64, |m, s| m.max(s.abs()));
        let scale = peak * f64::from(i16::MAX) / loudest;

        let data = wave.len() as u32 * 2;
        let mut wav = Vec::with_capacity(44 + data as usize);
        wav.extend(b"RIFF");
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes()); // PCM header size
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 2).to_le_bytes()); // bytes per second
        wav.extend(2u16.to_le_bytes()); // bytes per sample
        wav.extend(16u16.to_le_bytes()); // bits per sample
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        wav.extend(
            wave.iter()
                .flat_map(|s| ((s * scale).round() as i16).to_le_bytes()),
        );
        Some(wav)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_in_existing_config_files_still_parse() {
        for name in ["none", "ping", "chime", "alert", "marimba", "glow", "own"] {
            let sound: Sound = serde_json::from_str(&format!("\"{name}\"")).unwrap();
            assert_eq!(sound == Sound::None, name == "none");
        }
    }

    #[test]
    fn an_own_file_is_copied_replaced_and_forgotten() {
        let base = std::env::temp_dir().join(format!("sessionglow-sound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("sounds");
        let (ding, dong, text) = (
            base.join("Ding.WAV"),
            base.join("dong.mp3"),
            base.join("x.txt"),
        );
        std::fs::write(&ding, "ding").unwrap();
        std::fs::write(&dong, "dong").unwrap();
        std::fs::write(&text, "x").unwrap();

        assert_eq!(adopt(&dir, State::Done, &ding).unwrap(), "Ding.WAV");
        let copy = own_file(&dir, State::Done, "Ding.WAV").unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"ding");
        // Refused files leave the chosen one alone.
        assert!(adopt(&dir, State::Done, &text).is_err());
        assert!(adopt(&dir, State::Done, &base.join("gone.wav")).is_err());
        let big = std::fs::File::create(base.join("big.wav")).unwrap();
        big.set_len(MAX_BYTES + 1).unwrap();
        assert!(adopt(&dir, State::Done, &base.join("big.wav")).is_err());
        assert!(copy.exists());

        adopt(&dir, State::Done, &dong).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "replaced");
        forget(&dir, State::Done);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);

        // A name from the config cannot lead out of the folder.
        let odd = own_file(&dir, State::Done, r"..\..\secret.wav").unwrap();
        assert_eq!(odd, dir.join("done.wav"));
        assert_eq!(own_file(&dir, State::Done, "tool.exe"), None);
    }

    #[test]
    fn none_is_silent_and_the_others_are_valid_clean_wavs() {
        assert_eq!(Sound::None.wav(), None);
        for sound in Sound::AUDIBLE {
            let wav = sound.wav().unwrap();
            // To listen: set SESSIONGLOW_SOUND_DIR to a folder and run this test.
            if let Ok(dir) = std::env::var("SESSIONGLOW_SOUND_DIR") {
                let name = format!("{sound:?}.wav").to_lowercase();
                std::fs::write(std::path::Path::new(&dir).join(name), &wav).unwrap();
            }
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[8..16], b"WAVEfmt ");
            let riff = u32::from_le_bytes(wav[4..8].try_into().unwrap());
            assert_eq!(riff as usize, wav.len() - 8);
            let data = u32::from_le_bytes(wav[40..44].try_into().unwrap());
            assert_eq!(data as usize, wav.len() - 44);
            let (pairs, rest) = wav[44..].as_chunks::<2>();
            assert!(rest.is_empty());
            let samples: Vec<i16> = pairs.iter().map(|b| i16::from_le_bytes(*b)).collect();
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            // Audible, with plenty of headroom.
            assert!((8_000..16_000).contains(&peak), "{sound:?} peak {peak}");
            let seconds = samples.len() as f64 / f64::from(RATE);
            assert!((0.5..=1.2).contains(&seconds), "{sound:?} is short");
            assert_eq!(samples[0], 0, "{sound:?} starts in silence");
            let tail = &samples[samples.len() - 100..];
            assert!(
                tail.iter().all(|s| s.abs() < 8),
                "{sound:?} ends in silence"
            );
            let mean = samples.iter().map(|s| f64::from(*s)).sum::<f64>() / samples.len() as f64;
            assert!(mean.abs() < 5.0, "{sound:?} has a DC offset of {mean}");
            // A click is a jump between neighbours; a soft tone never makes one.
            let jump = samples
                .windows(2)
                .map(|w| w[0].abs_diff(w[1]))
                .max()
                .unwrap();
            assert!(jump < 3_500, "{sound:?} jumps by {jump}");
            // Most of the energy is in the first half: it rings out, it does not drone.
            let energy = |s: &[i16]| s.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
            let (first, second) = samples.split_at(samples.len() / 2);
            assert!(energy(first) > 2.0 * energy(second), "{sound:?} dies away");
        }
    }
}
