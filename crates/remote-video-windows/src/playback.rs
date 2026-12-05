use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows::core::{w, Interface};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dxgi::{
        Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
        DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER,
        SWP_SHOWWINDOW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOPARENTNOTIFY,
    },
};

use crate::{
    DecodePath, Decoder, Device, MediaFoundation, Target, MAX_FRAMES, MAX_RECORDING_BYTES,
};

/// A native video pane attached to the UI thread's window.
pub struct VideoPane {
    child: HWND,
    stop: RefCell<Option<Sender<()>>>,
    _ui_thread: PhantomData<Rc<()>>,
}

impl VideoPane {
    pub fn new(parent: WindowHandle<'_>) -> Result<Self> {
        let RawWindowHandle::Win32(parent) = parent.as_raw() else {
            anyhow::bail!("Expected a Win32 parent window");
        };
        // The parent handle is valid for creation. STATIC is a
        // standard child window class, and all mutations stay on the UI thread.
        let child = unsafe {
            CreateWindowExW(
                WS_EX_NOPARENTNOTIFY | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("DeskVNC video surface"),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(HWND(parent.hwnd.get() as _)),
                None,
                None,
                None,
            )
        }?;
        Ok(Self {
            child,
            stop: RefCell::new(None),
            _ui_thread: PhantomData,
        })
    }

    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) -> Result<()> {
        let visibility = if width > 0 && height > 0 {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        unsafe {
            SetWindowPos(
                self.child,
                None,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE | SWP_NOZORDER | visibility,
            )?;
        }
        Ok(())
    }

    pub fn play(&self, recording: Vec<u8>, adapter_index: u32) -> Result<Playback> {
        ensure!(
            !recording.is_empty() && recording.len() <= MAX_RECORDING_BYTES,
            "Invalid H.264 recording size"
        );
        let mut current = self.stop.borrow_mut();
        ensure!(
            current.is_none(),
            "This video pane already has a swap chain"
        );
        let (stop, cancelled) = mpsc::channel();
        let (events, status) = mpsc::channel();
        let child = self.child.0 as isize;
        let worker = thread::Builder::new()
            .name("deskvnc-dxgi-playback".into())
            .spawn(move || {
                if let Err(error) = play(
                    recording,
                    adapter_index,
                    HWND(child as _),
                    &cancelled,
                    &events,
                ) {
                    let _ = events.send(PlaybackStatus::Failed(format!("{error:#}")));
                }
            })?;
        *current = Some(stop.clone());
        Ok(Playback {
            stop,
            status,
            worker,
        })
    }
}

/// Nonblocking playback status from the video thread.
pub enum PlaybackStatus {
    Ready { size: (u32, u32), adapter: String },
    Finished { submitted: u32 },
    Failed(String),
}

pub struct Playback {
    stop: Sender<()>,
    status: Receiver<PlaybackStatus>,
    worker: thread::JoinHandle<()>,
}

impl Playback {
    pub fn request_stop(&self) {
        let _ = self.stop.send(());
    }

    pub fn is_stopped(&self) -> bool {
        self.worker.is_finished()
    }

    pub fn status(&self) -> impl Iterator<Item = PlaybackStatus> + '_ {
        self.status.try_iter()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Drop for VideoPane {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.get_mut().take() {
            let _ = stop.send(());
        }
        unsafe {
            let _ = DestroyWindow(self.child);
        }
    }
}

fn play(
    recording: Vec<u8>,
    adapter_index: u32,
    child: HWND,
    cancelled: &Receiver<()>,
    events: &Sender<PlaybackStatus>,
) -> Result<()> {
    let media = MediaFoundation::start()?;
    let device = Device::open(adapter_index)?;
    let mut decoder = Decoder::open(&media, &recording, &device, DecodePath::Dxgi)?;
    let size = decoder.size;
    let swap_chain = open_swap_chain(&device, child, size)?;
    // D3D11 keeps the identity of back buffer zero across Present calls.
    let mut target = Target::with_output(&device, size, Some(unsafe { swap_chain.GetBuffer(0)? }))?;
    if events
        .send(PlaybackStatus::Ready {
            size,
            adapter: device.name.clone(),
        })
        .is_err()
    {
        return Ok(());
    }
    let mut frames = 0;
    let mut clock = None;
    while matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        let Some(frame) = decoder.next()? else { break };
        ensure!(frames < MAX_FRAMES, "Recording exceeds {MAX_FRAMES} frames");
        let (start, timestamp) = *clock.get_or_insert_with(|| (Instant::now(), frame.1));
        let offset = frame.1.saturating_sub(timestamp).max(0) as u64;
        ensure!(
            offset <= 6_000_000_000,
            "Recording timestamp exceeds ten minutes"
        );
        let delay = Duration::from_nanos(offset * 100).saturating_sub(start.elapsed());
        if !matches!(
            cancelled.recv_timeout(delay),
            Err(RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
        let surface = frame.surface()?;
        target.convert(&surface.texture, surface.subresource)?;
        target.finish()?;
        drop(frame);

        // Submit without waiting for vblank on this thread. Timestamps pace the
        // file, while DWM controls composition and display of queued presents.
        unsafe { swap_chain.Present(0, DXGI_PRESENT(0)).ok()? };
        frames += 1;
    }
    if !matches!(cancelled.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        return Ok(());
    }
    ensure!(frames > 0, "Recording yielded no video frames");
    let submitted = unsafe { swap_chain.GetLastPresentCount()? };
    let _ = events.send(PlaybackStatus::Finished { submitted });
    // Preserve the last back buffer while the window displays it.
    let _ = cancelled.recv();
    Ok(())
}

fn open_swap_chain(device: &Device, child: HWND, size: (u32, u32)) -> Result<IDXGISwapChain1> {
    let dxgi: IDXGIDevice = device.raw.cast()?;
    unsafe {
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        factory
            .CreateSwapChainForHwnd(
                &device.raw,
                child,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0,
                    Height: size.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                },
                None,
                None,
            )
            .context("Creating the child window's DXGI swap chain")
    }
}
