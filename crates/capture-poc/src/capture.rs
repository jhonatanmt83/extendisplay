//! Captures one display with ScreenCaptureKit.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime, kCMTimeZero};
use objc2_core_video::{CVImageBuffer, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};

const TIMEOUT: Duration = Duration::from_secs(5);

pub enum Event<'a> {
    Frame(&'a CVImageBuffer, CMTime),
    /// The display refreshed without changes.
    Unchanged,
    Stopped(String),
}

type Handler = Box<dyn Fn(Event) + Send + Sync>;

pub struct Capture {
    stream: Retained<SCStream>,
    _receiver: Retained<Receiver>,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Capture {
    /// Calls `handler` on a serial background queue, once per display refresh.
    /// `max_fps` of 0 delivers every frame the display shows.
    pub fn start(
        display: &SCDisplay,
        (width, height): (usize, usize),
        max_fps: i32,
        handler: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let receiver = Receiver::new(Box::new(handler));
        let queue = DispatchQueue::new("extendisplay.capture", None);
        let stream = unsafe {
            let config = SCStreamConfiguration::new();
            config.setWidth(width);
            config.setHeight(height);
            config.setMinimumFrameInterval(match max_fps {
                0 => kCMTimeZero,
                _ => CMTime::new(1, max_fps),
            });
            config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            config.setQueueDepth(4);
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::new(),
            );
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*receiver)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*receiver),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| e.localizedDescription().to_string())?;
            stream
        };
        wait_for("start the capture", |done| unsafe {
            stream.startCaptureWithCompletionHandler(Some(done));
        })?;
        Ok(Self {
            stream,
            _receiver: receiver,
            _queue: queue,
        })
    }

    pub fn stop(self) -> Result<(), String> {
        wait_for("stop the capture", |done| unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(done));
        })
    }
}

/// Returns `None` while ScreenCaptureKit does not list the display yet.
pub fn find_display(id: u32) -> Result<Option<Retained<SCDisplay>>, String> {
    let (sender, receiver) = mpsc::channel();
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = match unsafe { content.as_ref() } {
                Some(content) => Ok(unsafe { content.displays() }
                    .iter()
                    .find(|display| unsafe { display.displayID() } == id)
                    .map(SendDisplay)),
                None => Err(describe(error)),
            };
            let _ = sender.send(result);
        },
    );
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    let found = receiver
        .recv_timeout(TIMEOUT)
        .map_err(|_| "timed out listing displays")??;
    Ok(found.map(|display| display.0))
}

/// Moves an immutable display description out of the completion handler.
struct SendDisplay(Retained<SCDisplay>);
// SAFETY: SCDisplay is immutable, and only one thread uses it at a time.
unsafe impl Send for SendDisplay {}

fn wait_for(
    action: &str,
    call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    let block = RcBlock::new(move |error: *mut NSError| {
        let result = if error.is_null() {
            Ok(())
        } else {
            Err(describe(error))
        };
        let _ = sender.send(result);
    });
    call(&block);
    receiver
        .recv_timeout(TIMEOUT)
        .map_err(|_| format!("timed out trying to {action}"))?
        .map_err(|e| format!("could not {action}: {e}"))
}

fn describe(error: *mut NSError) -> String {
    match unsafe { error.as_ref() } {
        Some(error) => error.localizedDescription().to_string(),
        None => "unknown error".into(),
    }
}

struct Ivars {
    handler: Handler,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "ExtendisplayCaptureReceiver"]
    #[ivars = Ivars]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl SCStreamOutput for Receiver {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            _kind: SCStreamOutputType,
        ) {
            let image = unsafe { sample.image_buffer() };
            (self.ivars().handler)(match &image {
                Some(image) => Event::Frame(image, unsafe { sample.presentation_time_stamp() }),
                None => Event::Unchanged,
            });
        }
    }

    unsafe impl SCStreamDelegate for Receiver {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let reason = error.localizedDescription();
            (self.ivars().handler)(Event::Stopped(format!(
                "macOS stopped the capture: {reason}"
            )));
        }
    }
);

impl Receiver {
    fn new(handler: Handler) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars { handler });
        unsafe { msg_send![super(this), init] }
    }
}
