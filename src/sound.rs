//! Little sounds: a soft tick when Homing clicks, a low bump when a key
//! matches nothing. They're made here (a few milliseconds of synthesised
//! audio written to WAV files once) and played with whatever player is
//! around: pw-play, paplay or aplay.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Click,
    Bump,
}

pub struct Player {
    dir: PathBuf,
    player: Option<&'static str>,
    ready: bool,
    children: Vec<Child>,
}

const RATE: u32 = 44_100;

impl Player {
    pub fn new() -> Player {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("homing");
        let player = ["pw-play", "paplay", "aplay"].into_iter().find(|p| on_path(p));
        Player { dir, player, ready: false, children: Vec::new() }
    }

    pub fn available(&self) -> bool {
        self.player.is_some()
    }

    pub fn play(&mut self, s: Sound) {
        self.reap();
        let Some(player) = self.player else { return };
        if !self.ready {
            if let Err(e) = self.write_files() {
                eprintln!("homing: couldn't make the sound files: {e}");
                self.player = None;
                return;
            }
            self.ready = true;
        }
        let file = self.dir.join(match s {
            Sound::Click => "click.wav",
            Sound::Bump => "bump.wav",
        });
        let mut cmd = Command::new(player);
        if player == "aplay" {
            cmd.arg("-q");
        }
        match cmd
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => self.children.push(c),
            Err(_) => self.player = None,
        }
    }

    /// Collects finished players so they don't linger as zombies.
    pub fn reap(&mut self) {
        self.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }

    fn write_files(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        write_wav(&self.dir.join("click.wav"), &click())?;
        write_wav(&self.dir.join("bump.wav"), &bump())?;
        Ok(())
    }
}

fn on_path(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

/// A short, soft tick: a high blip that dies away in a few milliseconds,
/// with a touch of noise so it sounds like a key rather than a beep.
fn click() -> Vec<i16> {
    let n = (RATE as f32 * 0.035) as usize;
    let mut seed = 0x1234_5678u32;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let env = (-t * 260.0).exp();
            let tone = (t * 2.0 * std::f32::consts::PI * 1850.0).sin() * 0.55
                + (t * 2.0 * std::f32::consts::PI * 3700.0).sin() * 0.15;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise =
                ((seed >> 9) as f32 / (1u32 << 23) as f32 - 1.0) * (-t * 900.0).exp() * 0.35;
            ((tone * env + noise) * 0.32 * i16::MAX as f32) as i16
        })
        .collect()
}

/// A low, round "nope": a short falling tone.
fn bump() -> Vec<i16> {
    let n = (RATE as f32 * 0.11) as usize;
    let mut phase = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let freq = 240.0 - 90.0 * (t / 0.11);
            phase += 2.0 * std::f32::consts::PI * freq / RATE as f32;
            let attack = (t / 0.004).min(1.0);
            let env = attack * (-t * 30.0).exp();
            (phase.sin() * env * 0.4 * i16::MAX as f32) as i16
        })
        .collect()
}

fn write_wav(path: &Path, samples: &[i16]) -> std::io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_and_not_clipped() {
        for s in [click(), bump()] {
            assert!(s.len() > 100 && s.len() < RATE as usize / 4);
            assert!(s.iter().all(|&x| x.unsigned_abs() < i16::MAX as u16));
            // They fade out.
            assert!(s.last().unwrap().unsigned_abs() < 2000);
        }
    }

    #[test]
    fn wav_header() {
        let dir = std::env::temp_dir().join(format!("homing-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        write_wav(&p, &[0, 1, -1]).unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[..4], b"RIFF");
        assert_eq!(&b[8..12], b"WAVE");
        assert_eq!(b.len(), 44 + 6);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
