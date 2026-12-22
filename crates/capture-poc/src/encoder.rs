//! Hardware H.264 encoder tuned for low latency.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex, kCMTimeInvalid, kCMVideoCodecType_H264,
};
use objc2_core_video::CVImageBuffer;
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTProfileLevel_H264_High_AutoLevel, kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};

use crate::annexb;

pub struct EncodedFrame {
    /// Annex B. Keyframes start with their parameter sets.
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub encode_time: Duration,
}

pub struct Config {
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    pub bits_per_second: i32,
}

type Handler = Box<dyn Fn(Result<EncodedFrame, String>) + Send + Sync>;

struct Sink {
    epoch: Instant,
    handler: Handler,
}

pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
    /// Boxed because the session keeps its address until it is invalidated.
    sink: Box<Sink>,
}

// SAFETY: VTCompressionSession may be used from any thread, and `Handler` is Send + Sync.
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

impl Encoder {
    pub fn new(
        config: &Config,
        handler: impl Fn(Result<EncodedFrame, String>) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let sink = Box::new(Sink {
            epoch: Instant::now(),
            handler: Box::new(handler),
        });
        let yes = CFBoolean::new(true);
        let specification = unsafe {
            CFDictionary::<CFString, CFBoolean>::from_slices(
                &[
                    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                ],
                &[yes, yes],
            )
        };
        let mut session = ptr::null_mut();
        let status = unsafe {
            VTCompressionSession::create(
                None,
                config.width,
                config.height,
                kCMVideoCodecType_H264,
                Some(specification.as_opaque()),
                None,
                None,
                Some(on_encoded),
                (&raw const *sink).cast_mut().cast(),
                NonNull::from(&mut session),
            )
        };
        check("create the encoder", status)?;
        let session = NonNull::new(session).ok_or("the encoder is null")?;
        let encoder = Self {
            session: unsafe { CFRetained::from_raw(session) },
            sink,
        };

        let number = CFNumber::new_i32;
        unsafe {
            encoder.set(kVTCompressionPropertyKey_RealTime, yes)?;
            encoder.set(
                kVTCompressionPropertyKey_AllowFrameReordering,
                CFBoolean::new(false),
            )?;
            encoder.set(
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_High_AutoLevel,
            )?;
            encoder.set(
                kVTCompressionPropertyKey_AverageBitRate,
                &number(config.bits_per_second),
            )?;
            encoder.set(
                kVTCompressionPropertyKey_ExpectedFrameRate,
                &number(config.fps),
            )?;
            encoder.set(
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                &number(config.fps * 2),
            )?;
            check(
                "prepare the encoder",
                encoder.session.prepare_to_encode_frames(),
            )?;
        }
        Ok(encoder)
    }

    pub fn encode(&self, image: &CVImageBuffer, timestamp: CMTime) -> Result<(), String> {
        let started = self.sink.epoch.elapsed().as_nanos() as usize;
        let status = unsafe {
            self.session.encode_frame(
                image,
                timestamp,
                kCMTimeInvalid,
                None,
                // The start time travels in the pointer itself and is never dereferenced.
                ptr::without_provenance_mut(started),
                ptr::null_mut(),
            )
        };
        check("encode a frame", status)
    }

    /// Waits until every submitted frame reached the handler.
    pub fn finish(&self) -> Result<(), String> {
        check("finish encoding", unsafe {
            self.session.complete_frames(kCMTimeInvalid)
        })
    }

    fn set(&self, key: &CFString, value: &CFType) -> Result<(), String> {
        let status = unsafe { VTSessionSetProperty(&self.session, key, Some(value)) };
        check(&format!("set {key}"), status)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // After this returns, the callback no longer runs and `sink` can go.
        unsafe { self.session.invalidate() };
    }
}

unsafe extern "C-unwind" fn on_encoded(
    sink: *mut c_void,
    started: *mut c_void,
    status: i32,
    flags: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    let sink = unsafe { &*sink.cast::<Sink>() };
    let started = Duration::from_nanos(started.addr() as u64);
    let encode_time = sink.epoch.elapsed().saturating_sub(started);
    let frame = check("encode a frame", status).and_then(|()| {
        let sample = unsafe { sample.as_ref() }
            .ok_or_else(|| format!("the encoder dropped a frame ({flags:?})"))?;
        let (data, keyframe) = to_annexb(sample)?;
        Ok(EncodedFrame {
            data,
            keyframe,
            encode_time,
        })
    });
    (sink.handler)(frame);
}

fn to_annexb(sample: &CMSampleBuffer) -> Result<(Vec<u8>, bool), String> {
    let block = unsafe { sample.data_buffer() }.ok_or("the frame has no data")?;
    let mut data = vec![0u8; unsafe { block.data_length() }];
    if data.is_empty() {
        return Err("the frame is empty".into());
    }
    let status =
        unsafe { block.copy_data_bytes(0, data.len(), NonNull::from(&mut data[0]).cast()) };
    check("read a frame", status)?;

    let truncated = |_| "the encoder returned a truncated frame".to_string();
    let keyframe = annexb::is_keyframe(&data).map_err(truncated)?;
    let mut out = Vec::with_capacity(data.len() + 64);
    if keyframe {
        let format = unsafe { sample.format_description() }.ok_or("the frame has no format")?;
        push_parameter_sets(&mut out, &format)?;
    }
    annexb::push_length_prefixed(&mut out, &data).map_err(truncated)?;
    Ok((out, keyframe))
}

fn push_parameter_sets(out: &mut Vec<u8>, format: &CMFormatDescription) -> Result<(), String> {
    let mut index = 0;
    loop {
        let (mut bytes, mut size, mut count) = (ptr::null(), 0, 0);
        let status = unsafe {
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format,
                index,
                &mut bytes,
                &mut size,
                &mut count,
                ptr::null_mut(),
            )
        };
        check("read the parameter sets", status)?;
        annexb::push_nal(out, unsafe { std::slice::from_raw_parts(bytes, size) });
        index += 1;
        if index >= count {
            return Ok(());
        }
    }
}

fn check(action: &str, status: i32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        _ => Err(format!("could not {action} (status {status})")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use objc2_core_video::{CVPixelBufferCreate, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange};

    use super::*;

    #[test]
    fn first_frame_is_a_keyframe_with_parameter_sets() {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&frames);
        let config = Config {
            width: 640,
            height: 360,
            fps: 60,
            bits_per_second: 2_000_000,
        };
        let encoder = Encoder::new(&config, move |f| output.lock().unwrap().push(f)).unwrap();

        let mut image = ptr::null_mut();
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                640,
                360,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut image),
            )
        };
        assert_eq!(status, 0);
        let image = unsafe { CFRetained::from_raw(NonNull::new(image).unwrap()) };
        for i in 0..3 {
            encoder
                .encode(&image, unsafe { CMTime::new(i, 60) })
                .unwrap();
        }
        encoder.finish().unwrap();

        let frames = frames.lock().unwrap();
        let frames: Vec<_> = frames.iter().map(|f| f.as_ref().unwrap()).collect();
        assert_eq!(
            frames.iter().map(|f| f.keyframe).collect::<Vec<_>>(),
            [true, false, false]
        );
        // Start code followed by a sequence parameter set (NAL type 7).
        assert_eq!(frames[0].data[..4], [0, 0, 0, 1]);
        assert_eq!(frames[0].data[4] & 0x1f, 7);
    }
}
