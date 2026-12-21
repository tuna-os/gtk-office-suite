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
        if data.is_empty() {
            Err(RecorderError::NoData)
        } else {
            Ok(data)
        }
    }
}
