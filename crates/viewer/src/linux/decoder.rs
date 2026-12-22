//! H.264 decoder from GStreamer, on the graphics card if it can.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_channel::Sender;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use gstreamer_video::prelude::*;
use gstreamer_video::{VideoFrame, VideoInfo, video_frame};

use super::parameters::add_room;
use super::{Event, notify};
use crate::connection::Failure;

/// GStreamer carries this time through the decoder, which identifies each frame.
const FRAME_DURATION: gst::ClockTime = gst::ClockTime::from_nseconds(16_666_667);

/// The graphics card, and the processor if the card cannot. The processor uses slices,
/// because decoding several frames at the same time delays them.
const METHODS: [&str; 2] = [
    "vah264dec ! vapostproc",
    "avdec_h264 thread-type=slice ! videoconvert",
];

/// Far more than any frame needs.
const STALL_LIMIT: Duration = Duration::from_secs(2);

pub struct Decoder {
    size: (u32, u32),
    methods: &'static [&'static str],
    events: Sender<Event>,
    /// Starts with the first frame, because only decoding tells if a method works.
    running: Option<Running>,
}

struct Running {
    pipeline: gst::Pipeline,
    source: AppSrc,
    held: Arc<Mutex<Held>>,
}

/// Frames inside the decoder, and since when nothing comes out.
#[derive(Default)]
struct Held {
    frames: u32,
    since: Option<Instant>,
}

impl Held {
    fn enter(&mut self, now: Instant) {
        self.frames += 1;
        self.since.get_or_insert(now);
    }

    fn leave(&mut self, now: Instant) {
        self.frames = self.frames.saturating_sub(1);
        self.since = (self.frames > 0).then_some(now);
    }

    /// Several frames can arrive together after a slow moment of the network, so only
    /// the time tells that the decoder stopped.
    fn is_stalled(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.duration_since(since) > STALL_LIMIT)
    }
}

/// Who receives the pictures and failures of a pipeline.
enum Destination {
    /// Still proving that the method works.
    Trial(mpsc::Sender<Event>),
    Window(Sender<Event>),
}

impl Destination {
    fn notify(&self, event: Event) {
        match self {
            // Nobody listens to a method that was already discarded.
            Self::Trial(first) => drop(first.send(event)),
            Self::Window(events) => notify(events, event),
        }
    }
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
    pub fn new(size: (u32, u32), events: Sender<Event>) -> Result<Self, Failure> {
        gst::init()?;
        Ok(Self {
            size,
            methods: &METHODS,
            events,
            running: None,
        })
    }

    /// The first frame waits for its picture, the others do not.
    pub fn decode(&mut self, frame: u32, data: Vec<u8>) -> Result<(), Failure> {
        let data = add_room(data);
        match &self.running {
            Some(running) => running.decode(frame, data),
            None => {
                self.running = Some(self.start(frame, &data)?);
                Ok(())
            }
        }
    }

    /// Fails if the decoder stopped giving pictures.
    pub fn check(&self) -> Result<(), Failure> {
        match &self.running {
            Some(running) if running.held.lock().unwrap().is_stalled(Instant::now()) => {
                Err("the decoder stopped".into())
            }
            _ => Ok(()),
        }
    }

    fn start(&self, frame: u32, data: &[u8]) -> Result<Running, Failure> {
        let mut failures = Vec::new();
        for method in self.methods {
            match Running::start(method, self.size, &self.events, frame, data) {
                Ok(running) => return Ok(running),
                Err(failure) => {
                    eprintln!("Cannot decode with {method}: {failure}");
                    failures.push(failure.to_string());
                }
            }
        }
        Err(format!("could not decode the image: {}", failures.join("; ")).into())
    }
}

impl Running {
    /// Returns once the first picture came out and is on its way to `events`.
    fn start(
        method: &str,
        (width, height): (u32, u32),
        events: &Sender<Event>,
        frame: u32,
        data: &[u8],
    ) -> Result<Self, Failure> {
        let pipeline = gst::parse::launch(&format!(
            "appsrc name=source is-live=true format=time max-bytes=0 ! h264parse ! {method} \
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

        let (trial, first) = mpsc::channel();
        let destination = Arc::new(Mutex::new(Destination::Trial(trial)));
        let held = Arc::new(Mutex::new(Held::default()));
        let (left, pictures) = (Arc::clone(&held), Arc::clone(&destination));
        element::<AppSink>(&pipeline, "pictures")?.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let picture = to_picture(&sample).ok_or(gst::FlowError::Error)?;
                    left.lock().unwrap().leave(Instant::now());
                    let event = Event::Picture(Box::new(picture));
                    pictures.lock().unwrap().notify(event);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let bus = pipeline.bus().expect("every pipeline has one");
        let failures = Arc::clone(&destination);
        bus.set_sync_handler(move |_, message| {
            if let gst::MessageView::Error(error) = message.view() {
                let failure = format!("could not decode the image: {}", error.error());
                failures
                    .lock()
                    .unwrap()
                    .notify(Event::Failed(failure.into()));
            }
            gst::BusSyncReply::Drop
        });

        // From here on, every way out stops the pipeline.
        let running = Self {
            pipeline,
            source,
            held,
        };
        running.pipeline.set_state(gst::State::Playing)?;
        running.decode(frame, data.to_vec())?;
        match first.recv_timeout(STALL_LIMIT) {
            Ok(Event::Failed(failure)) => return Err(failure),
            Ok(picture) => notify(events, picture),
            Err(RecvTimeoutError::Timeout) => return Err("no picture came out".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("the pipeline ended".into()),
        }
        *destination.lock().unwrap() = Destination::Window(events.clone());
        // Something could fail between the picture and the change of destination.
        for event in first.try_iter() {
            notify(events, event);
        }
        Ok(running)
    }

    fn decode(&self, frame: u32, data: Vec<u8>) -> Result<(), Failure> {
        self.held.lock().unwrap().enter(Instant::now());
        let mut buffer = gst::Buffer::from_mut_slice(data);
        let details = buffer.get_mut().expect("nobody else has it yet");
        details.set_pts(FRAME_DURATION * u64::from(frame));
        details.set_duration(FRAME_DURATION);
        self.source.push_buffer(buffer)?;
        Ok(())
    }
}

impl Drop for Running {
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
    use super::*;

    const DELIMITER: [u8; 5] = [0, 0, 0, 1, 9];
    /// One blue picture of 320x192.
    const KEYFRAME: &[u8] = include_bytes!("keyframe.h264");
    const SOFTWARE: &str = METHODS[1];

    /// Decodes one frame and returns what the window receives.
    fn try_methods(methods: &'static [&'static str]) -> (Result<(), Failure>, Vec<Event>) {
        let (events, inbox) = async_channel::unbounded();
        let mut decoder = Decoder::new((320, 192), events).unwrap();
        decoder.methods = methods;
        let result = decoder.decode(7, KEYFRAME.to_vec());
        drop(decoder);
        (
            result,
            std::iter::from_fn(|| inbox.try_recv().ok()).collect(),
        )
    }

    fn assert_one_picture((result, events): (Result<(), Failure>, Vec<Event>)) {
        result.unwrap();
        let [Event::Picture(picture)] = &events[..] else {
            panic!("expected one picture and nothing else");
        };
        assert_eq!((picture.frame, picture.size()), (7, (320, 192)));
    }

    #[test]
    fn the_processor_decodes_if_the_card_has_no_decoder() {
        assert_one_picture(try_methods(&["missing_decoder", SOFTWARE]));
    }

    #[test]
    fn the_processor_decodes_if_the_card_fails_while_decoding() {
        assert_one_picture(try_methods(&[
            "identity error-after=1 ! avdec_h264 ! videoconvert",
            SOFTWARE,
        ]));
    }

    #[test]
    fn the_processor_decodes_if_the_card_gives_no_picture() {
        assert_one_picture(try_methods(&[
            "identity drop-probability=1 ! avdec_h264 ! videoconvert",
            SOFTWARE,
        ]));
    }

    #[test]
    fn fails_once_if_nothing_can_decode() {
        let (result, events) = try_methods(&["missing_decoder", "another_missing_decoder"]);
        let failure = result.unwrap_err().to_string();
        assert!(failure.contains("missing_decoder") && failure.contains("another_missing"));
        assert!(events.is_empty());
    }

    #[test]
    fn only_a_long_wait_with_frames_inside_is_a_stall() {
        let start = Instant::now();
        let later = start + STALL_LIMIT + Duration::from_millis(1);
        let mut held = Held::default();
        assert!(!held.is_stalled(later), "nothing to wait for");

        for _ in 0..4 {
            held.enter(start);
        }
        assert!(!held.is_stalled(start), "a burst is normal");
        assert!(held.is_stalled(later));

        held.leave(later);
        assert!(!held.is_stalled(later), "pictures come out again");
        for _ in 0..3 {
            held.leave(later);
        }
        assert!(!held.is_stalled(later + STALL_LIMIT * 2), "all came out");
    }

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
        let mut decoder = Decoder::new((1920, 1080), events).unwrap();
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
