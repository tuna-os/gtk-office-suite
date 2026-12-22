// SPDX-License-Identifier: AGPL-3.0-or-later
//! Records mono 16 kHz WAV audio from the default microphone.

use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(super) enum RecorderError {
    Start,
    Recording,
    NoData,
}

impl std::fmt::Display for RecorderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Start => "Could not start microphone recording.",
            Self::Recording => "Microphone recording failed.",
            Self::NoData => "The microphone recording was empty.",
        })
    }
}

impl std::error::Error for RecorderError {}

pub(super) struct AudioRecorder {
    pipeline: gst::Pipeline,
    data: Arc<Mutex<Vec<u8>>>,
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl AudioRecorder {
    pub(super) fn start() -> Result<Self, RecorderError> {
        gst::init().map_err(|_| RecorderError::Start)?;
        let pipeline = gst::parse::launch(
            "autoaudiosrc ! audioconvert ! audioresample ! audio/x-raw,rate=16000,channels=1 ! wavenc ! appsink name=sink",
        )
        .map_err(|_| RecorderError::Start)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| RecorderError::Start)?;
        let sink = pipeline
            .by_name("sink")
            .ok_or(RecorderError::Start)?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| RecorderError::Start)?;
        sink.set_property("sync", false);

        let data = Arc::new(Mutex::new(Vec::new()));
        let captured = data.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let mut data = captured.lock().map_err(|_| gst::FlowError::Error)?;
                    data.extend_from_slice(map.as_slice());
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| RecorderError::Start)?;
        Ok(Self { pipeline, data })
    }

    pub(super) fn stop(self) -> Result<Vec<u8>, RecorderError> {
        if !self.pipeline.send_event(gst::event::Eos::new()) {
            let _ = self.pipeline.set_state(gst::State::Null);
            return Err(RecorderError::Recording);
        }
        let result = self.pipeline.bus().and_then(|bus| {
            bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(5),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
        });
        let _ = self.pipeline.set_state(gst::State::Null);
        let Some(message) = result else {
            return Err(RecorderError::Recording);
        };
        if matches!(message.view(), gst::MessageView::Error(_)) {
            return Err(RecorderError::Recording);
        }
        let data = self
            .data
            .lock()
            .map_err(|_| RecorderError::Recording)?
            .clone();
        let data = finalize_wav(data);
        if data.len() <= WAV_HEADER_MIN {
            Err(RecorderError::NoData)
        } else {
            Ok(data)
        }
    }
}

const WAV_HEADER_MIN: usize = 44;

/// `wavenc` cannot seek back through an appsink, so the RIFF and data sizes
/// in its header are placeholders. Write the real sizes.
fn finalize_wav(mut wav: Vec<u8>) -> Vec<u8> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return wav;
    }
    let total = wav.len();
    wav[4..8].copy_from_slice(&((total - 8) as u32).to_le_bytes());
    let mut pos = 12;
    while pos + 8 <= total {
        let size = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if &wav[pos..pos + 4] == b"data" {
            let len = (total - pos - 8) as u32;
            wav[pos + 4..pos + 8].copy_from_slice(&len.to_le_bytes());
            break;
        }
        pos = pos.saturating_add(8).saturating_add(size + (size & 1));
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(riff: u32, data: u32, pcm: usize) -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend(riff.to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend([1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0, 0x7d, 0, 0, 2, 0, 16, 0]);
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v.extend(vec![0u8; pcm]);
        v
    }

    #[test]
    fn placeholder_sizes_are_replaced() {
        let fixed = finalize_wav(wav(u32::MAX, u32::MAX, 100));
        assert_eq!(fixed, wav(136, 100, 100));
    }

    #[test]
    fn non_wav_is_untouched() {
        assert_eq!(finalize_wav(b"nope".to_vec()), b"nope");
    }

    #[test]
    fn header_only_counts_as_empty_length() {
        assert!(finalize_wav(wav(0, 0, 0)).len() <= WAV_HEADER_MIN);
    }
}
