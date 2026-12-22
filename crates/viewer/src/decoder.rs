//! Hardware H.264 decoder from Media Foundation.

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{Error, Interface, Result};

use crate::gpu::Gpu;

/// Media Foundation carries this time through the decoder, which identifies each frame.
const FRAME_DURATION: i64 = 166_667;

pub struct Decoder {
    transform: IMFTransform,
    _manager: IMFDXGIDeviceManager,
}

pub struct Picture {
    pub frame: u32,
    pub texture: ID3D11Texture2D,
    pub index: u32,
    /// The decoder reuses the texture once this is released.
    _sample: IMFSample,
}

impl Decoder {
    /// Media Foundation must be started on this process.
    pub fn new(gpu: &Gpu, (width, height): (u32, u32)) -> Result<Self> {
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let attributes = transform.GetAttributes()?;
            if attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(Error::new(
                    MF_E_UNSUPPORTED_D3D_TYPE,
                    "the decoder cannot use the graphics card",
                ));
            }
            attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;

            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.expect("set on success");
            manager.ResetDevice(&gpu.device, token)?;
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            input.SetUINT64(
                &MF_MT_FRAME_SIZE,
                u64::from(width) << 32 | u64::from(height),
            )?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &input, 0)?;

            let decoder = Self {
                transform,
                _manager: manager,
            };
            decoder.choose_output()?;
            decoder
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            decoder
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(decoder)
        }
    }

    /// Decodes one frame and passes every finished picture to `show`.
    pub fn decode(
        &self,
        frame: u32,
        data: &[u8],
        mut show: impl FnMut(Picture) -> Result<()>,
    ) -> Result<()> {
        let sample = to_sample(frame, data)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0)? };
        while let Some(picture) = self.next_picture()? {
            show(picture)?;
        }
        Ok(())
    }

    /// Returns `None` when the decoder needs more input.
    fn next_picture(&self) -> Result<Option<Picture>> {
        loop {
            let mut output = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            // With a graphics device, the decoder provides the output samples.
            let result = unsafe { self.transform.ProcessOutput(0, &mut output, &mut status) };
            let [output] = output;
            let sample = ManuallyDrop::into_inner(output.pSample);
            drop(ManuallyDrop::into_inner(output.pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.choose_output()?;
                    continue;
                }
                Err(e) => return Err(e),
            }
            let Some(sample) = sample else { continue };
            unsafe {
                let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
                let mut texture = std::ptr::null_mut();
                buffer.GetResource(&ID3D11Texture2D::IID, &mut texture)?;
                return Ok(Some(Picture {
                    frame: ((sample.GetSampleTime()? + FRAME_DURATION / 2) / FRAME_DURATION) as u32,
                    texture: ID3D11Texture2D::from_raw(texture),
                    index: buffer.GetSubresourceIndex()?,
                    _sample: sample,
                }));
            }
        }
    }

    fn choose_output(&self) -> Result<()> {
        for index in 0.. {
            unsafe {
                // Fails with MF_E_NO_MORE_TYPES if NV12 is not in the list.
                let output = self.transform.GetOutputAvailableType(0, index)?;
                if output.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    return self.transform.SetOutputType(0, &output, 0);
                }
            }
        }
        unreachable!("the list of types is finite")
    }
}

fn to_sample(frame: u32, data: &[u8]) -> Result<IMFSample> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut target = std::ptr::null_mut();
        buffer.Lock(&mut target, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(data.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(i64::from(frame) * FRAME_DURATION)?;
        sample.SetSampleDuration(FRAME_DURATION)?;
        Ok(sample)
    }
}
