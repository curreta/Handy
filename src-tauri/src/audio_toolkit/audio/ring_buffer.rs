use std::sync::Mutex;

use crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE;

struct Inner {
    buf: Vec<f32>,
    write_pos: usize,
    total_written: usize,
}

/// Circular buffer storing f32 samples at 16 kHz mono.
pub struct AudioRingBuffer {
    inner: Mutex<Inner>,
}

impl AudioRingBuffer {
    /// Create a new ring buffer that holds `duration_secs` seconds of audio.
    pub fn new(duration_secs: u32) -> Self {
        let capacity = WHISPER_SAMPLE_RATE as usize * duration_secs as usize;
        Self {
            inner: Mutex::new(Inner {
                buf: vec![0.0; capacity],
                write_pos: 0,
                total_written: 0,
            }),
        }
    }

    /// Append samples into the circular buffer, wrapping around as needed.
    pub fn push(&self, samples: &[f32]) {
        let mut inner = self.inner.lock().unwrap();
        let cap = inner.buf.len();
        if cap == 0 {
            return;
        }

        for &s in samples {
            let pos = inner.write_pos;
            inner.buf[pos] = s;
            inner.write_pos = (pos + 1) % cap;
        }
        inner.total_written += samples.len();
    }

    /// Extract the last `duration_secs` seconds of audio in chronological order.
    pub fn clip_last(&self, duration_secs: u32) -> Vec<f32> {
        let inner = self.inner.lock().unwrap();
        let cap = inner.buf.len();
        if cap == 0 {
            return Vec::new();
        }

        let requested = WHISPER_SAMPLE_RATE as usize * duration_secs as usize;
        let available = requested.min(inner.total_written).min(cap);
        if available == 0 {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(available);
        // Start reading `available` samples behind write_pos
        let start = (inner.write_pos + cap - available) % cap;
        if start + available <= cap {
            out.extend_from_slice(&inner.buf[start..start + available]);
        } else {
            // Wraps around
            out.extend_from_slice(&inner.buf[start..]);
            out.extend_from_slice(&inner.buf[..available - (cap - start)]);
        }
        out
    }

    /// Resize the buffer, preserving the most recent data.
    pub fn resize(&self, duration_secs: u32) {
        let new_cap = WHISPER_SAMPLE_RATE as usize * duration_secs as usize;
        let mut inner = self.inner.lock().unwrap();
        let old_cap = inner.buf.len();

        if new_cap == old_cap {
            return;
        }

        // Extract current data in order
        let available = inner.total_written.min(old_cap);
        let start = (inner.write_pos + old_cap - available) % old_cap;
        let mut ordered = Vec::with_capacity(available);
        if start + available <= old_cap {
            ordered.extend_from_slice(&inner.buf[start..start + available]);
        } else {
            ordered.extend_from_slice(&inner.buf[start..]);
            ordered.extend_from_slice(&inner.buf[..available - (old_cap - start)]);
        }

        // Keep only the most recent samples that fit in the new buffer
        let keep = ordered.len().min(new_cap);
        let mut new_buf = vec![0.0; new_cap];
        let src_start = ordered.len() - keep;
        new_buf[..keep].copy_from_slice(&ordered[src_start..]);

        inner.buf = new_buf;
        inner.write_pos = keep % new_cap;
        inner.total_written = keep;
    }

    /// Zero out the buffer.
    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.buf.fill(0.0);
        inner.write_pos = 0;
        inner.total_written = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_clip() {
        let rb = AudioRingBuffer::new(1); // 16000 samples
        let samples: Vec<f32> = (0..8000).map(|i| i as f32).collect();
        rb.push(&samples);

        let clip = rb.clip_last(1);
        assert_eq!(clip.len(), 8000);
        assert_eq!(clip[0], 0.0);
        assert_eq!(clip[7999], 7999.0);
    }

    #[test]
    fn wraparound() {
        let rb = AudioRingBuffer::new(1);
        // Write more than capacity
        let samples: Vec<f32> = (0..20000).map(|i| i as f32).collect();
        rb.push(&samples);

        let clip = rb.clip_last(1);
        assert_eq!(clip.len(), 16000);
        // Should contain the last 16000 samples
        assert_eq!(clip[0], 4000.0);
        assert_eq!(clip[15999], 19999.0);
    }

    #[test]
    fn resize_preserves_recent() {
        let rb = AudioRingBuffer::new(2); // 32000
        let samples: Vec<f32> = (0..32000).map(|i| i as f32).collect();
        rb.push(&samples);

        rb.resize(1); // shrink to 16000

        let clip = rb.clip_last(1);
        assert_eq!(clip.len(), 16000);
        assert_eq!(clip[0], 16000.0);
        assert_eq!(clip[15999], 31999.0);
    }
}
