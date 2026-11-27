//! What a run needs from the platform beside Direct3D 12 itself, with no
//! title: a swap chain on a Direct3D 12 queue, and the system's HLSL
//! compiler keeping a shader's `[RootSignature]` (every compute shader of
//! ours, the indirect argument clamp among them, takes its root signature
//! from there).
//!
//! On Windows both always hold. Under Wine they hold only with DXVK's
//! `dxgi.dll` (Wine's own falls back to wined3d with vkd3d-proton's queue
//! and crashes) and Microsoft's `d3dcompiler_47.dll` (Wine's own drops the
//! attribute). `scripts/linux/tools.sh` installs both;
//! `scripts/linux/test-wine.sh victory-gpu --test platform` runs this.
#![cfg(windows)]

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, s, w};

/// The host device, or `None` (and the test passes) on a machine without one.
fn device() -> Option<ID3D12Device> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain creation, out pointer ours.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.ok()?;
    if device.is_none() {
        eprintln!("no Direct3D 12 device: skipped");
    }
    device
}

#[test]
fn hlsl_keeps_the_root_signature() {
    let Some(device) = device() else { return };
    let source = r#"
#define RS "RootConstants(num32BitConstants=2, b0), SRV(t0), UAV(u0)"
cbuffer Record : register(b0) { uint a; uint b; };
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    dst.Store(id.x * 4, src.Load(id.x * 4) + a + b);
}
"#;
    let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    // SAFETY: the source and names live through the call; out pointers ours;
    // the blobs' own bytes.
    unsafe {
        let r = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("platform"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = r {
            let text = errors.map(|b| {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                ))
                .into_owned()
            });
            panic!("D3DCompile: {e} {}", text.unwrap_or_default());
        }
        let code = code.unwrap();
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).expect(
            "no root signature in the compiled shader: the system's d3dcompiler_47.dll \
             dropped [RootSignature] (under Wine: Wine's own; install Microsoft's, \
             scripts/linux/tools.sh)",
        );
        let _pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })
            .expect("compute pipeline");
    }
}

#[test]
fn a_swap_chain_presents_on_a_direct3d_12_queue() {
    let Some(device) = device() else { return };
    // SAFETY: plain creation and calls on live objects; the window is ours.
    unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("platform test"),
            WS_POPUP,
            0,
            0,
            64,
            64,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let chain: IDXGISwapChain3 = factory
            .CreateSwapChainForHwnd(&queue, hwnd, &desc, None, None)
            .expect("swap chain on a Direct3D 12 queue")
            .cast()
            .unwrap();
        for _ in 0..3 {
            chain.Present(0, DXGI_PRESENT(0)).ok().expect("present");
        }
        let _back: ID3D12Resource = chain.GetBuffer(chain.GetCurrentBackBufferIndex()).unwrap();
        drop(chain);
        let _ = DestroyWindow(hwnd);
    }
}
