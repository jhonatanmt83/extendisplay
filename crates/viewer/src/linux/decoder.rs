//! H.264 decoder from GStreamer, on the graphics card if it can.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use async_channel::Sender;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use gstreamer_video::prelude::*;
use gstreamer_video::{VideoFrame, VideoInfo, video_frame};

use super::parameters::add_room;
use super::{Event, notify};
use crate::connection::Failure;
use crate::network::MAX_HELD_FRAMES;

/// GStreamer carries this time through the decoder, which identifies each frame.
const FRAME_DURATION: gst::ClockTime = gst::ClockTime::from_nseconds(16_666_667);

const HARDWARE: &str = "vah264dec ! vapostproc";
/// Slices, because decoding several frames at the same time delays them.
const SOFTWARE: &str = "avdec_h264 thread-type=slice ! videoconvert";

pub struct Decoder {
    pipeline: gst::Pipeline,
    source: AppSrc,
    /// Frames inside the decoder.
    held: Arc<AtomicU32>,
}

/// Four bytes per pixel: blue, green, red and an unused one.
pub struct Picture {
    pub frame: u32,
    pixels: VideoFrame<video_frame::Readable>,
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        (self.pixels.width(), self.pixels.height())
    }

    /// Bytes from the start of one line to the next one.
    pub fn stride(&self) -> usize {
        self.pixels.plane_stride()[0] as usize
    }
}

impl AsRef<[u8]> for Picture {
    fn as_ref(&self) -> &[u8] {
        self.pixels.plane_data(0).expect("BGRx has one plane")
    }
}

impl Decoder {
    /// Sends every finished picture to `events`.
    pub fn new((width, height): (u32, u32), events: Sender<Event>) -> Result<Self, Failure> {
        gst::init()?;
        let converted = if gst::ElementFactory::find("vah264dec").is_some() {
            HARDWARE
        } else if gst::ElementFactory::find("avdec_h264").is_some() {
            eprintln!("The graphics card cannot decode H.264 here, so the processor will.");
            SOFTWARE
        } else {
            return Err("no H.264 decoder: install gstreamer1.0-plugins-bad".into());
        };
        let pipeline = gst::parse::launch(&format!(
            "appsrc name=source is-live=true format=time max-bytes=0 ! h264parse ! {converted} \
             ! video/x-raw,format=BGRx ! appsink name=pictures sync=false"
        ))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "GStreamer did not create a pipeline")?;
        let source = element::<AppSrc>(&pipeline, "source")?;
        source.set_caps(Some(
            &gst::Caps::builder("video/x-h264")
                .field("stream-format", "byte-stream")
                .field("alignment", "au")
                .field("width", width as i32)
                .field("height", height as i32)
                .field("framerate", gst::Fraction::new(60, 1))
                .field("colorimetry", "bt709")
                .build(),
        ));

        let held = Arc::new(AtomicU32::new(0));
        let (left, pictures) = (Arc::clone(&held), events.clone());
        element::<AppSink>(&pipeline, "pictures")?.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let picture = to_picture(&sample).ok_or(gst::FlowError::Error)?;
                    left.fetch_sub(1, Ordering::SeqCst);
                    notify(&pictures, Event::Picture(Box::new(picture)));
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let bus = pipeline.bus().expect("every pipeline has one");
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(error) = message.view() {
                let failure = format!("could not decode the image: {}", error.error());
                notify(&events, Event::Failed(failure.into()));
            }
            gst::BusSyncReply::Drop
        });
        let decoder = Self {
            pipeline,
            source,
            held,
        };
        decoder.pipeline.set_state(gst::State::Playing)?;
        Ok(decoder)
    }

    pub fn decode(&self, frame: u32, data: Vec<u8>) -> Result<(), Failure> {
        let held = self.held.fetch_add(1, Ordering::SeqCst);
        if held > MAX_HELD_FRAMES {
            return Err(format!("the decoder is holding {held} frames").into());
        }
        let mut buffer = gst::Buffer::from_mut_slice(add_room(data));
        let details = buffer.get_mut().expect("nobody else has it yet");
        details.set_pts(FRAME_DURATION * u64::from(frame));
        details.set_duration(FRAME_DURATION);
        self.source.push_buffer(buffer)?;
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn element<T: IsA<gst::Element>>(pipeline: &gst::Pipeline, name: &str) -> Result<T, Failure> {
    pipeline
        .by_name(name)
        .and_then(|element| element.downcast().ok())
        .ok_or_else(|| format!("GStreamer has no {name}").into())
}

fn to_picture(sample: &gst::Sample) -> Option<Picture> {
    let info = VideoInfo::from_caps(sample.caps()?).ok()?;
    let buffer = sample.buffer_owned()?;
    let half = FRAME_DURATION / 2;
    let frame = ((buffer.pts()? + half).nseconds() / FRAME_DURATION.nseconds()) as u32;
    let pixels = VideoFrame::from_buffer_readable(buffer, &info).ok()?;
    Some(Picture { frame, pixels })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const DELIMITER: [u8; 5] = [0, 0, 0, 1, 9];

    /// A decoder that waits for the next frame would add 17 ms to everything.
    #[test]
    #[ignore = "needs a 1920x1080 stream with delimiters in EXTENDISPLAY_STREAM"]
    fn returns_each_frame_before_the_next_one() {
        let data = std::fs::read(std::env::var_os("EXTENDISPLAY_STREAM").unwrap()).unwrap();
        let mut starts: Vec<_> = (0..data.len())
            .filter(|&at| data[at..].starts_with(&DELIMITER))
            .collect();
        starts.push(data.len());

        let (events, inbox) = async_channel::unbounded();
        let decoder = Decoder::new((1920, 1080), events).unwrap();
        let mut times = Vec::new();
        for (frame, part) in (0..).zip(starts.windows(2)) {
            let start = Instant::now();
            decoder
                .decode(frame, data[part[0]..part[1]].to_vec())
                .unwrap();
            let event = loop {
                if let Ok(event) = inbox.try_recv() {
                    break event;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "frame {frame} did not come out"
                );
                std::thread::sleep(Duration::from_micros(100));
            };
            match event {
                Event::Picture(picture) => {
                    assert_eq!((picture.frame, picture.size()), (frame, (1920, 1080)));
                }
                Event::Failed(failure) => panic!("{failure}"),
            }
            times.push(start.elapsed());
        }
        times.sort();
        println!(
            "{} frames, p50 {:?}, p95 {:?}",
            times.len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    }
}
