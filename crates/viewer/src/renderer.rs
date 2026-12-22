//! Converts decoded pictures to RGB on the graphics card and shows them.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result};

use crate::decoder::Picture;
use crate::gpu::Gpu;
use crate::layout;

pub struct Renderer {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    swap_chain: IDXGISwapChain1,
}

impl Renderer {
    pub fn new(gpu: &Gpu, window: HWND, source: (u32, u32), screen: (u32, u32)) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory2 = gpu
                .device
                .cast::<IDXGIDevice>()?
                .GetAdapter()?
                .GetParent()?;
            let swap_chain = factory.CreateSwapChainForHwnd(
                &gpu.device,
                window,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: screen.0,
                    Height: screen.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    // With two, showing a frame waits for the screen to refresh.
                    BufferCount: 3,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                },
                None,
                None,
            )?;
            factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;

            let device: ID3D11VideoDevice = gpu.device.cast()?;
            let context: ID3D11VideoContext1 = gpu.context.cast()?;
            let rate = DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            };
            let enumerator =
                device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: rate,
                    InputWidth: source.0,
                    InputHeight: source.1,
                    OutputFrameRate: rate,
                    OutputWidth: screen.0,
                    OutputHeight: screen.1,
                    Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
                })?;
            let processor = device.CreateVideoProcessor(&enumerator, 0)?;

            // The decoder pads the picture to a multiple of 16 lines, so crop it.
            let crop = RECT {
                left: 0,
                top: 0,
                right: source.0 as i32,
                bottom: source.1 as i32,
            };
            let target = layout::fit(source, screen);
            let target = RECT {
                left: target.left,
                top: target.top,
                right: target.right,
                bottom: target.bottom,
            };
            context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&crop));
            context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&target));
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            Ok(Self {
                device,
                context,
                enumerator,
                processor,
                swap_chain,
            })
        }
    }

    pub fn show(&self, picture: &Picture) -> Result<()> {
        unsafe {
            let back_buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut output = None;
            self.device.CreateVideoProcessorOutputView(
                &back_buffer,
                &self.enumerator,
                &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&mut output),
            )?;
            let output = output.expect("set on success");

            let mut input = None;
            self.device.CreateVideoProcessorInputView(
                &picture.texture,
                &self.enumerator,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: picture.index,
                        },
                    },
                },
                Some(&mut input),
            )?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                &output,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result?;
            // Interval 0 replaces a frame that still waits, instead of queueing behind it.
            self.swap_chain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}
