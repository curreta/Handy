use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use log::{debug, error, info, warn};
use tauri::AppHandle;

#[cfg(target_os = "linux")]
use crate::audio_toolkit::audio::pipewire::PipeWireCapture;
use crate::audio_toolkit::audio::resampler::FrameResampler;
use crate::audio_toolkit::audio::ring_buffer::AudioRingBuffer;
use crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE;
use crate::audio_toolkit::vad::{SmoothedVad, VadFrame, VoiceActivityDetector};
use crate::audio_toolkit::SileroVad;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::get_settings;

use tauri::Manager;

/// Commands sent to the mic capture worker thread.
enum RingCmd {
    Shutdown,
}

pub struct RingBufferManager {
    app_handle: AppHandle,
    mic_buffer: Arc<AudioRingBuffer>,
    #[cfg(target_os = "linux")]
    sys_buffer: Arc<AudioRingBuffer>,
    enabled: Arc<AtomicBool>,
    mic_worker: Mutex<Option<JoinHandle<()>>>,
    #[cfg(target_os = "linux")]
    pw_capture: Mutex<Option<PipeWireCapture>>,
    mic_cmd_tx: Mutex<Option<std::sync::mpsc::Sender<RingCmd>>>,
}

impl RingBufferManager {
    pub fn new(app: &AppHandle) -> Self {
        let settings = get_settings(app);
        let duration_secs = (settings.ring_buffer_duration_minutes as u32) * 60;

        Self {
            app_handle: app.clone(),
            mic_buffer: Arc::new(AudioRingBuffer::new(duration_secs)),
            #[cfg(target_os = "linux")]
            sys_buffer: Arc::new(AudioRingBuffer::new(duration_secs)),
            enabled: Arc::new(AtomicBool::new(false)),
            mic_worker: Mutex::new(None),
            #[cfg(target_os = "linux")]
            pw_capture: Mutex::new(None),
            mic_cmd_tx: Mutex::new(None),
        }
    }

    /// Start the mic capture thread, pushing resampled 16kHz mono into the ring buffer.
    pub fn start(&self) -> Result<(), String> {
        if self.enabled.load(Ordering::Relaxed) {
            return Ok(());
        }

        let settings = get_settings(&self.app_handle);

        // Reuse device selection logic from AudioRecordingManager
        let rm = self.app_handle.try_state::<Arc<AudioRecordingManager>>();

        let device = if rm.is_some() {
            get_effective_mic_device(&self.app_handle, &settings)
        } else {
            None
        };

        let device = match device {
            Some(d) => d,
            None => {
                // Fall back to default input device
                let host = crate::audio_toolkit::get_cpal_host();
                use cpal::traits::HostTrait;
                host.default_input_device()
                    .ok_or("No default input device available")?
            }
        };

        let config = device
            .default_input_config()
            .map_err(|e| format!("Failed to get device config: {e}"))?;

        let in_sample_rate = config.sample_rate().0 as usize;
        let in_channels = config.channels() as usize;

        let buffer = Arc::clone(&self.mic_buffer);
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<RingCmd>();

        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);

        // Build the cpal stream
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => {
                let buffer = Arc::clone(&buffer);
                let frame_dur = Duration::from_millis(30);
                let resampler = Arc::new(Mutex::new(FrameResampler::new(
                    in_sample_rate,
                    WHISPER_SAMPLE_RATE as usize,
                    frame_dur,
                )));

                device
                    .build_input_stream(
                        &config.into(),
                        move |data: &[f32], _: &cpal::InputCallbackInfo| {
                            if !running_clone.load(Ordering::Relaxed) {
                                return;
                            }
                            // Downmix to mono if needed
                            let mono: Vec<f32> = if in_channels == 1 {
                                data.to_vec()
                            } else {
                                data.chunks(in_channels)
                                    .map(|ch| ch.iter().sum::<f32>() / in_channels as f32)
                                    .collect()
                            };

                            let buf_ref = &buffer;
                            if let Ok(mut res) = resampler.lock() {
                                res.push(&mono, |frame| {
                                    buf_ref.push(frame);
                                });
                            }
                        },
                        |err| {
                            error!("Ring buffer mic stream error: {err}");
                        },
                        None,
                    )
                    .map_err(|e| format!("Failed to build input stream: {e}"))?
            }
            cpal::SampleFormat::I16 => {
                let buffer = Arc::clone(&buffer);
                let frame_dur = Duration::from_millis(30);
                let resampler = Arc::new(Mutex::new(FrameResampler::new(
                    in_sample_rate,
                    WHISPER_SAMPLE_RATE as usize,
                    frame_dur,
                )));

                device
                    .build_input_stream(
                        &config.into(),
                        move |data: &[i16], _: &cpal::InputCallbackInfo| {
                            if !running_clone.load(Ordering::Relaxed) {
                                return;
                            }
                            let f32_data: Vec<f32> =
                                data.iter().map(|&s| s as f32 / 32768.0).collect();
                            let mono: Vec<f32> = if in_channels == 1 {
                                f32_data
                            } else {
                                f32_data
                                    .chunks(in_channels)
                                    .map(|ch| ch.iter().sum::<f32>() / in_channels as f32)
                                    .collect()
                            };

                            let buf_ref = &buffer;
                            if let Ok(mut res) = resampler.lock() {
                                res.push(&mono, |frame| {
                                    buf_ref.push(frame);
                                });
                            }
                        },
                        |err| {
                            error!("Ring buffer mic stream error: {err}");
                        },
                        None,
                    )
                    .map_err(|e| format!("Failed to build input stream: {e}"))?
            }
            fmt => return Err(format!("Unsupported sample format: {fmt:?}")),
        };

        stream
            .play()
            .map_err(|e| format!("Failed to start stream: {e}"))?;

        // Spawn worker thread to own the stream and listen for shutdown
        let worker = thread::Builder::new()
            .name("ring-buffer-mic".into())
            .spawn(move || {
                let _stream = stream; // keep alive
                loop {
                    match cmd_rx.recv_timeout(Duration::from_secs(1)) {
                        Ok(RingCmd::Shutdown) => {
                            running.store(false, Ordering::Relaxed);
                            break;
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                debug!("Ring buffer mic worker exited");
            })
            .map_err(|e| format!("Failed to spawn mic worker: {e}"))?;

        *self.mic_cmd_tx.lock().unwrap() = Some(cmd_tx);
        *self.mic_worker.lock().unwrap() = Some(worker);
        self.enabled.store(true, Ordering::Relaxed);

        info!("Ring buffer mic capture started");
        Ok(())
    }

    /// Stop the mic capture thread.
    pub fn stop(&self) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }

        if let Some(tx) = self.mic_cmd_tx.lock().unwrap().take() {
            let _ = tx.send(RingCmd::Shutdown);
        }
        if let Some(worker) = self.mic_worker.lock().unwrap().take() {
            let _ = worker.join();
        }

        self.enabled.store(false, Ordering::Relaxed);
        info!("Ring buffer mic capture stopped");
    }

    /// Start capturing system audio via PipeWire (Linux only).
    #[cfg(target_os = "linux")]
    pub fn start_system_audio(&self) -> Result<(), String> {
        let mut pw = self.pw_capture.lock().unwrap();
        if pw.is_some() {
            return Ok(());
        }
        let capture = PipeWireCapture::start(Arc::clone(&self.sys_buffer))?;
        *pw = Some(capture);
        info!("Ring buffer system audio capture started");
        Ok(())
    }

    /// Stop capturing system audio (Linux only).
    #[cfg(target_os = "linux")]
    pub fn stop_system_audio(&self) {
        let mut pw = self.pw_capture.lock().unwrap();
        if let Some(ref mut capture) = *pw {
            capture.stop();
        }
        *pw = None;
        info!("Ring buffer system audio capture stopped");
    }

    #[cfg(not(target_os = "linux"))]
    pub fn start_system_audio(&self) -> Result<(), String> {
        Err("System audio capture is only supported on Linux".to_string())
    }

    #[cfg(not(target_os = "linux"))]
    pub fn stop_system_audio(&self) {
        // no-op on non-Linux
    }

    /// Extract audio from the buffer(s), mix if system audio is available,
    /// and apply VAD to strip silence.
    pub fn clip(&self, duration_secs: u32) -> Result<Vec<f32>, String> {
        let mic_samples = self.mic_buffer.clip_last(duration_secs);

        if mic_samples.is_empty() {
            return Err("No audio in replay buffer".to_string());
        }

        // Mix with system audio on Linux
        #[cfg(target_os = "linux")]
        let mixed = {
            let sys_samples = self.sys_buffer.clip_last(duration_secs);
            if sys_samples.is_empty() {
                mic_samples
            } else {
                mix_audio(&mic_samples, &sys_samples)
            }
        };
        #[cfg(not(target_os = "linux"))]
        let mixed = mic_samples;

        // Run VAD to strip silence
        let vad_path = self
            .app_handle
            .path()
            .resolve(
                "resources/models/silero_vad_v4.onnx",
                tauri::path::BaseDirectory::Resource,
            )
            .map_err(|e| format!("Failed to resolve VAD path: {e}"))?;

        let silero = SileroVad::new(vad_path.to_str().unwrap(), 0.3)
            .map_err(|e| format!("Failed to create VAD: {e}"))?;
        let mut vad = SmoothedVad::new(Box::new(silero), 15, 15, 2);

        let frame_size = 480; // 30ms at 16kHz
        let mut speech_samples = Vec::new();

        for chunk in mixed.chunks(frame_size) {
            if chunk.len() < frame_size {
                // Pad the last frame
                let mut padded = chunk.to_vec();
                padded.resize(frame_size, 0.0);
                match vad.push_frame(&padded) {
                    Ok(VadFrame::Speech(data)) => speech_samples.extend_from_slice(data),
                    Ok(VadFrame::Noise) => {}
                    Err(e) => {
                        warn!("VAD error on final frame: {e}");
                        speech_samples.extend_from_slice(chunk);
                    }
                }
            } else {
                match vad.push_frame(chunk) {
                    Ok(VadFrame::Speech(data)) => speech_samples.extend_from_slice(data),
                    Ok(VadFrame::Noise) => {}
                    Err(e) => {
                        warn!("VAD error: {e}");
                        speech_samples.extend_from_slice(chunk);
                    }
                }
            }
        }

        if speech_samples.is_empty() {
            return Err("No speech detected in replay buffer clip".to_string());
        }

        // Pad very short clips for Whisper
        if speech_samples.len() < WHISPER_SAMPLE_RATE as usize {
            speech_samples.resize(WHISPER_SAMPLE_RATE as usize * 5 / 4, 0.0);
        }

        Ok(speech_samples)
    }

    /// Resize both ring buffers to a new duration in minutes.
    pub fn update_buffer_duration(&self, minutes: u32) {
        let secs = minutes * 60;
        self.mic_buffer.resize(secs);
        #[cfg(target_os = "linux")]
        self.sys_buffer.resize(secs);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

/// Get the effective microphone device using settings (mirrors AudioRecordingManager logic).
fn get_effective_mic_device(
    _app: &AppHandle,
    settings: &crate::settings::AppSettings,
) -> Option<cpal::Device> {
    use crate::audio_toolkit::list_input_devices;
    use crate::helpers::clamshell;

    let use_clamshell_mic = if let Ok(is_clamshell) = clamshell::is_clamshell() {
        is_clamshell && settings.clamshell_microphone.is_some()
    } else {
        false
    };

    let device_name = if use_clamshell_mic {
        settings.clamshell_microphone.as_ref().unwrap()
    } else {
        settings.selected_microphone.as_ref()?
    };

    match list_input_devices() {
        Ok(devices) => devices
            .into_iter()
            .find(|d| d.name == *device_name)
            .map(|d| d.device),
        Err(e) => {
            debug!("Failed to list devices, using default: {e}");
            None
        }
    }
}

/// Mix two audio buffers by sample-wise addition with clamping.
#[cfg(target_os = "linux")]
fn mix_audio(a: &[f32], b: &[f32]) -> Vec<f32> {
    let len = a.len().max(b.len());
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let sa = if i < a.len() { a[i] } else { 0.0 };
        let sb = if i < b.len() { b[i] } else { 0.0 };
        out.push((sa + sb).clamp(-1.0, 1.0));
    }
    out
}
