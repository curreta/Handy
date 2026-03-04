// Re-export all audio components
mod device;
#[cfg(target_os = "linux")]
pub mod pipewire;
mod recorder;
pub(crate) mod resampler;
pub mod ring_buffer;
mod utils;
mod visualizer;

pub use device::{list_input_devices, list_output_devices, CpalDeviceInfo};
pub use recorder::{is_microphone_access_denied, is_no_input_device_error, AudioRecorder};
pub use resampler::FrameResampler;
pub use ring_buffer::AudioRingBuffer;
pub use utils::{read_wav_samples, save_wav_file, verify_wav_file};
pub use visualizer::AudioVisualiser;
