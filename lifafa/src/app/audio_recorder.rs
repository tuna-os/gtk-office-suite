// SPDX-License-Identifier: AGPL-3.0-or-later
//! Records mono 16 kHz, 16-bit WAV audio from the default microphone.

use std::sync::{Arc, Mutex};

use gst::prelude::*;

use crate::i18n::i18n;

const RATE: u32 = 16_000;
const CHANNELS: u16 = 1;
const BYTES_PER_SAMPLE: u16 = 2;

#[derive(Debug)]
pub(super) enum RecorderError {
    Start,
    Recording,
    NoData,
}

impl std::fmt::Display for RecorderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&match self {
            Self::Start => i18n("Could not start microphone recording."),
            Self::Recording => i18n("Microphone recording failed."),
            Self::NoData => i18n("The microphone recording was empty."),
        })
    }
}

impl std::error::Error for RecorderError {}

/// A recording in progress. Dropping it stops the microphone and discards
/// what was recorded.
pub(super) struct AudioRecorder {
    pipeline: gst::Pipeline,
    /// The samples so far, without a header.
    pcm: Arc<Mutex<Vec<u8>>>,
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl AudioRecorder {
    pub(super) fn start() -> Result<Self, RecorderError> {
        Self::start_from("autoaudiosrc")
    }

    /// Records from `source`, an element in `gst-launch` syntax.
    ///
    /// The appsink takes raw samples and [`wav`] adds the header: `wavenc`
    /// rewrites its header at the end of the stream, which through an appsink
    /// arrives as 44 more bytes of audio.
    fn start_from(source: &str) -> Result<Self, RecorderError> {
        gst::init().map_err(|_| RecorderError::Start)?;
        let pipeline = gst::parse::launch(&format!(
            "{source} ! audioconvert ! audioresample \
             ! audio/x-raw,format=S16LE,layout=interleaved,rate={RATE},channels={CHANNELS} \
             ! appsink name=sink sync=false"
        ))
        .map_err(|_| RecorderError::Start)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| RecorderError::Start)?;
        let sink = pipeline
            .by_name("sink")
            .ok_or(RecorderError::Start)?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| RecorderError::Start)?;

        let pcm = Arc::new(Mutex::new(Vec::new()));
        let captured = pcm.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let mut pcm = captured.lock().map_err(|_| gst::FlowError::Error)?;
                    pcm.extend_from_slice(map.as_slice());
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // Made before playing, so a pipeline that fails to start is also
        // shut down by the drop.
        let recorder = Self { pipeline, pcm };
        recorder
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| RecorderError::Start)?;
        Ok(recorder)
    }

    /// Ends the recording and returns it as a WAV file. Blocks until the last
    /// samples have arrived.
    pub(super) fn stop(self) -> Result<Vec<u8>, RecorderError> {
        if !self.pipeline.send_event(gst::event::Eos::new()) {
            return Err(RecorderError::Recording);
        }
        let ended = self
            .pipeline
            .bus()
            .and_then(|bus| {
                bus.timed_pop_filtered(
                    gst::ClockTime::from_seconds(5),
                    &[gst::MessageType::Eos, gst::MessageType::Error],
                )
            })
            .ok_or(RecorderError::Recording)?;
        if matches!(ended.view(), gst::MessageView::Error(_)) {
            return Err(RecorderError::Recording);
        }
        let pcm = self.pcm.lock().map_err(|_| RecorderError::Recording)?;
        if pcm.is_empty() {
            return Err(RecorderError::NoData);
        }
        Ok(wav(&pcm))
    }
}

/// `pcm`, samples in the recorder's format, as a WAV file.
fn wav(pcm: &[u8]) -> Vec<u8> {
    let block = CHANNELS * BYTES_PER_SAMPLE;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&CHANNELS.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * u32::from(block)).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&(8 * BYTES_PER_SAMPLE).to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn u32_at(bytes: &[u8], at: usize) -> usize {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    }

    /// The real pipeline, with a test tone for the microphone.
    #[test]
    fn a_recording_is_one_wav_file_of_16_bit_samples() {
        let recorder =
            AudioRecorder::start_from("audiotestsrc is-live=true freq=1000 volume=0.5").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let wav = recorder.stop().unwrap();

        assert_eq!(wav.windows(4).filter(|w| w == b"RIFF").count(), 1);
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(&wav, 4), wav.len() - 8);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32_at(&wav, 40), wav.len() - 44);

        // 1 kHz at 16 kHz repeats every 16 samples and peaks at the volume,
        // but only when read as the 16-bit mono the header promises.
        let samples: Vec<i32> = wav[44..]
            .chunks_exact(2)
            .map(|s| i32::from(i16::from_le_bytes([s[0], s[1]])))
            .collect();
        assert!(samples.len() > 160, "{} samples", samples.len());
        assert!(samples
            .iter()
            .zip(&samples[16..])
            .all(|(a, b)| (a - b).abs() < 64));
        let peak = samples.iter().map(|s| s.abs()).max().unwrap();
        assert!((16_000..16_800).contains(&peak), "{peak}");
    }

    #[test]
    fn the_header_describes_the_samples() {
        let wav = wav(&[1, 2, 3, 4]);
        let mut expected = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        expected.extend_from_slice(b"\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0");
        expected.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(wav, expected);
    }

    #[test]
    fn a_source_that_cannot_start_is_an_error() {
        assert!(matches!(
            AudioRecorder::start_from("no-such-element"),
            Err(RecorderError::Start)
        ));
    }

    #[test]
    fn dropping_a_recording_stops_the_pipeline() {
        let recorder = AudioRecorder::start_from("audiotestsrc is-live=true").unwrap();
        let pipeline = recorder.pipeline.clone();
        drop(recorder);
        assert_eq!(pipeline.current_state(), gst::State::Null);
    }
}
