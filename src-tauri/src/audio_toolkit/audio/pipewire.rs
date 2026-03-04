use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use log::{debug, warn};

use super::resampler::FrameResampler;
use super::ring_buffer::AudioRingBuffer;

/// Captures system audio on Linux via `pw-record` subprocess writing raw PCM to stdout.
pub struct PipeWireCapture {
    child: Option<Child>,
    worker: Option<JoinHandle<()>>,
}

impl PipeWireCapture {
    /// Spawn `pw-record` targeting the default monitor source and push captured
    /// audio into the provided ring buffer. Audio is captured as s16 @ 48kHz mono
    /// and resampled to 16kHz f32 before being stored.
    pub fn start(buffer: Arc<AudioRingBuffer>) -> Result<Self, String> {
        // Check that pw-record is available
        Command::new("pw-record")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| {
                "pw-record not found. Install pipewire to capture system audio.".to_string()
            })?;

        let mut child = Command::new("pw-record")
            .args([
                "--target",
                "0",
                "--format",
                "s16",
                "--rate",
                "48000",
                "--channels",
                "1",
                "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn pw-record: {e}"))?;

        let stdout = child
            .stdout
            .take()
            .ok_or("Failed to capture pw-record stdout")?;

        let worker = thread::Builder::new()
            .name("pipewire-capture".into())
            .spawn(move || {
                pipewire_worker(stdout, buffer);
            })
            .map_err(|e| format!("Failed to spawn PipeWire worker thread: {e}"))?;

        debug!("PipeWire system audio capture started");

        Ok(Self {
            child: Some(child),
            worker: Some(worker),
        })
    }

    /// Stop capturing: kill the child process and join the worker thread.
    pub fn stop(&mut self) {
        if let Some(ref mut child) = self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }

        debug!("PipeWire system audio capture stopped");
    }
}

impl Drop for PipeWireCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn pipewire_worker(mut stdout: impl Read, buffer: Arc<AudioRingBuffer>) {
    let frame_dur = Duration::from_millis(30);
    let mut resampler = FrameResampler::new(48000, 16000, frame_dur);

    // Read in ~30ms chunks at 48kHz s16 mono = 2880 bytes
    let mut raw_buf = [0u8; 2880];

    loop {
        match stdout.read(&mut raw_buf) {
            Ok(0) => {
                debug!("pw-record stdout closed");
                break;
            }
            Ok(n) => {
                // Convert s16le bytes to f32 samples
                let sample_count = n / 2;
                let mut f32_samples = Vec::with_capacity(sample_count);
                for i in 0..sample_count {
                    let lo = raw_buf[i * 2] as i16;
                    let hi = (raw_buf[i * 2 + 1] as i16) << 8;
                    let sample = lo | hi;
                    f32_samples.push(sample as f32 / 32768.0);
                }

                // Resample 48kHz → 16kHz and push into ring buffer
                let buf_ref = &buffer;
                resampler.push(&f32_samples, |frame| {
                    buf_ref.push(frame);
                });
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::Interrupted {
                    warn!("pw-record read error: {e}");
                    break;
                }
            }
        }
    }
}
