//! Windows recorder: Windows.Graphics.Capture frames of a monitor or a
//! window, copied (cropped for an area) on the GPU and encoded by a Media
//! Foundation Sink Writer to a fragmented MP4 (H.264, or HEVC when an
//! encoder exists), with WASAPI loopback (system audio) and microphone
//! audio mixed into one AAC track.
//!
//! One worker thread owns the Direct3D device, the capture session and the
//! writer. The capture's frame pool only says a frame arrived; the worker
//! keeps the newest one and writes it at a constant frame rate (Windows
//! sends frames only when something changes, so a still screen would
//! otherwise make no keyframes and no fragments). Each audio source has a
//! thread of its own that hands its packets to the worker, which places
//! them on the recording's timeline (`AudioMixTimeline`) and encodes them
//! a quarter of a second behind the video, so both sources have arrived.
//!
//! Times are seconds of the performance counter: what frames
//! (`SystemRelativeTime`) and WASAPI packets (`u64QPCPosition`) are
//! stamped with, so `RecordingClock` takes pauses out of both alike.
//!
//! The file is written through a byte stream of our own that sees every
//! write: the fragmented MP4 sink writes the header, then appends
//! fragments, and at Finalize goes back once to fill in the movie
//! header's duration (`AppendLedger`). Appended bytes are final as soon
//! as they're written, so part 2 uploads them while the recording runs;
//! the header write is noted in `Progress::rewritten_below`, and the
//! parts it touched (part 1) are sent again at Stop. Should the sink ever
//! write anywhere else, nothing more counts as final and the rest uploads
//! after Stop.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{implement, Interface, Ref, BOOL, GUID, HSTRING, PCWSTR};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11RenderTargetView, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplaySettingsW, MonitorFromRect, DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;

use super::{
    bitrate, frame_rates, output_size, AudioMixTimeline, Capabilities, Codec, Microphone, Progress, Recorder, RecordingClock,
    Request, Target, AUDIO_BITRATE, FRAGMENT_SECONDS, SAMPLE_RATE,
};

/// How far behind the newest video the mixed audio is encoded, so both
/// sources' packets for that stretch have arrived.
const AUDIO_DELAY: f64 = 0.25;
/// How often the worker looks for work when nothing arrives.
const TICK: Duration = Duration::from_millis(4);
/// The longest stretch of video the worker catches up on after it fell
/// behind (a stalled encoder); beyond it the timeline skips ahead.
const MAX_CATCH_UP: f64 = 0.5;
/// The first frame's still is at most this long on its longer side.
const FIRST_FRAME_EDGE: u32 = 1280;
/// 100 ns units per second (Media Foundation's time base).
const UNITS: i64 = 10_000_000;

// MARK: - The platform interface

pub fn capabilities() -> Capabilities {
    let available = GraphicsCaptureSession::IsSupported().unwrap_or(false);
    Capabilities {
        available,
        hevc: hevc_works(),
        extension: "mp4".into(),
        frame_rates: frame_rates(max_refresh_rate()),
        window_mode: true,
        needs_h264_encoder: false,
        input_events: true,
        problem: (!available).then(|| crate::t!("Screen recording needs Windows 10 version 1903 or later.")),
    }
}

/// Active capture endpoints, by their friendly names. The ID is what
/// `RecordingOptions::microphone` holds.
pub fn microphones() -> Vec<Microphone> {
    let _com = Com::init();
    match list_microphones() {
        Ok(list) => list,
        Err(error) => {
            log::warn!("Couldn't list the microphones: {error}");
            Vec::new()
        }
    }
}

/// Starts recording; returns once the first frame was asked for (or with
/// why it couldn't start).
pub fn start(request: Request) -> Result<Box<dyn Recorder>, String> {
    let shared = Arc::new(Shared::default());
    let (events, receiver) = mpsc::channel();
    let (ready_sender, ready) = mpsc::channel();
    let path = request.path.clone();
    let worker = {
        let shared = shared.clone();
        let events = events.clone();
        std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || run_worker(request, shared, events, receiver, ready_sender))
            .map_err(|error| error.to_string())?
    };
    match ready.recv() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            let _ = worker.join();
            return Err(error);
        }
        Err(_) => {
            let _ = worker.join();
            return Err("The recorder stopped while starting".into());
        }
    }
    Ok(Box::new(WindowsRecorder { shared, events: Mutex::new(Some(events)), worker: Mutex::new(Some(worker)), path }))
}

// MARK: - The recorder handle

#[derive(Default)]
struct Shared {
    clock: Mutex<RecordingClock>,
    microphone_muted: AtomicBool,
    /// Tells the audio threads to stop.
    stopping: AtomicBool,
    first_frame: Mutex<Option<image::RgbaImage>>,
}

enum Event {
    /// The frame pool has a frame.
    Frame,
    /// Interleaved stereo f32 at 48 kHz, captured at `time` (seconds).
    Audio { samples: Vec<f32>, time: f64 },
    Finish,
    Discard,
}

struct WindowsRecorder {
    shared: Arc<Shared>,
    events: Mutex<Option<Sender<Event>>>,
    worker: Mutex<Option<JoinHandle<Result<f64, String>>>>,
    path: PathBuf,
}

impl WindowsRecorder {
    fn stop(&self, event: Event) -> Result<f64, String> {
        let Some(events) = self.events.lock().unwrap().take() else { return Err("The recording already ended".into()) };
        let _ = events.send(event);
        let worker = self.worker.lock().unwrap().take();
        match worker.map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("The recorder crashed".into()),
            None => Err("The recording already ended".into()),
        }
    }
}

impl Recorder for WindowsRecorder {
    fn pause(&self) {
        self.shared.clock.lock().unwrap().pause(now());
    }

    fn resume(&self) {
        self.shared.clock.lock().unwrap().resume(now());
    }

    fn elapsed(&self) -> f64 {
        self.shared.clock.lock().unwrap().elapsed(now())
    }

    fn set_microphone_muted(&self, muted: bool) {
        self.shared.microphone_muted.store(muted, Ordering::SeqCst);
    }

    fn finish(&self) -> Result<f64, String> {
        self.stop(Event::Finish)
    }

    fn discard(&self) {
        let _ = self.stop(Event::Discard);
        let _ = std::fs::remove_file(&self.path);
    }

    fn first_frame(&self) -> Option<image::RgbaImage> {
        self.shared.first_frame.lock().unwrap().clone()
    }
}

impl Drop for WindowsRecorder {
    /// A recorder dropped while running keeps what it recorded.
    fn drop(&mut self) {
        if self.events.lock().unwrap().is_some() {
            let _ = self.stop(Event::Finish);
        }
    }
}

// MARK: - The worker

fn run_worker(
    request: Request,
    shared: Arc<Shared>,
    events: Sender<Event>,
    receiver: Receiver<Event>,
    ready: Sender<Result<(), String>>,
) -> Result<f64, String> {
    let _com = Com::init();
    let _media = MediaFoundation::start();
    let mut recording = match Recording::open(&request, &shared, &events) {
        Ok(recording) => recording,
        Err(error) => {
            let _ = ready.send(Err(error.clone()));
            return Err(error);
        }
    };
    let _ = ready.send(Ok(()));
    drop(events);

    let mut discard = false;
    loop {
        match receiver.recv_timeout(TICK) {
            Ok(Event::Frame) => recording.take_frames(),
            Ok(Event::Audio { samples, time }) => recording.add_audio(&samples, time),
            Ok(Event::Finish) => break,
            Ok(Event::Discard) => {
                discard = true;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        recording.check_window();
        if let Err(error) = recording.write_due() {
            log::error!("Recording failed: {error}");
            request.progress.end(crate::t!("The recording failed: {0}", error));
            // Wait for the session to stop us, dropping what arrives.
            for event in receiver.iter() {
                match event {
                    Event::Finish => break,
                    Event::Discard => {
                        discard = true;
                        break;
                    }
                    _ => {}
                }
            }
            break;
        }
    }
    recording.close(discard)
}

/// A rectangle of the captured surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Crop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Where the recorded part of a monitor is on the captured surface (the
/// monitor's own pixels). `area` and `monitor` are virtual-screen pixels;
/// the surface may be another size if the two disagree about scaling.
fn crop_for_area(area: crate::captures::overlay::Area, monitor: crate::captures::overlay::Area, surface: (u32, u32)) -> Option<Crop> {
    let area = super::clip_to_monitor(area, monitor)?;
    let scale_x = f64::from(surface.0) / f64::from(monitor.width.max(1));
    let scale_y = f64::from(surface.1) / f64::from(monitor.height.max(1));
    let x = (f64::from(area.x - monitor.x) * scale_x).round().max(0.0) as u32;
    let y = (f64::from(area.y - monitor.y) * scale_y).round().max(0.0) as u32;
    let width = ((f64::from(area.width) * scale_x).round() as u32).min(surface.0.saturating_sub(x));
    let height = ((f64::from(area.height) * scale_y).round() as u32).min(surface.1.saturating_sub(y));
    (width >= 2 && height >= 2).then_some(Crop { x, y, width, height })
}

/// What's handed to the encoder for a crop: the crop itself cut to even
/// sides when that's the video's size, else the whole crop (the Sink
/// Writer's video processor scales it to the video's size).
fn encoder_input(crop: Crop, output: (u32, u32)) -> Crop {
    if output == (crop.width & !1, crop.height & !1) {
        Crop { width: output.0, height: output.1, ..crop }
    } else {
        crop
    }
}

/// The constant frame rate timeline: frame `index` is at `index / rate`
/// seconds. Returns the frames due by `position`, skipping ahead when
/// more than `MAX_CATCH_UP` behind.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FrameSlots {
    rate: u32,
    next: u64,
}

impl FrameSlots {
    fn time(&self, index: u64) -> f64 {
        index as f64 / f64::from(self.rate)
    }

    /// The frame indexes to write now.
    fn due(&mut self, position: f64) -> std::ops::Range<u64> {
        if position < self.time(self.next) {
            return self.next..self.next;
        }
        let last = (position * f64::from(self.rate)).floor() as u64;
        if position - self.time(self.next) > MAX_CATCH_UP {
            self.next = last;
        }
        let range = self.next..last + 1;
        self.next = last + 1;
        range
    }

    /// Seconds of video written.
    fn duration(&self) -> f64 {
        self.time(self.next)
    }
}

/// The newest captured frame, ready to encode.
enum Picture {
    Texture(ID3D11Texture2D),
    Pixels(Arc<Vec<u8>>),
}

struct Recording {
    progress: Arc<Progress>,
    shared: Arc<Shared>,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    pool_size: SizeInt32,
    /// The part of the captured surface recorded.
    crop: Crop,
    /// The size of what's handed to the encoder.
    input: (u32, u32),
    writer: Writer,
    stream: IMFByteStream,
    slots: FrameSlots,
    picture: Option<Picture>,
    timeline: Option<AudioMixTimeline>,
    audio_threads: Vec<JoinHandle<()>>,
    path: PathBuf,
    /// The window recorded, until it's gone.
    window: Option<usize>,
}

impl Recording {
    fn open(request: &Request, shared: &Arc<Shared>, events: &Sender<Event>) -> Result<Self, String> {
        let options = &request.options;
        let (device, context) = create_device().map_err(|error| format!("Direct3D: {error}"))?;
        // SAFETY: COM calls on live interfaces; the capture item comes from
        // a monitor or window handle the overlay picked.
        unsafe {
            if let Ok(multithread) = device.cast::<ID3D11Multithread>() {
                let _ = multithread.SetMultithreadProtected(true);
            }
            let dxgi: IDXGIDevice = device.cast().map_err(|error| error.to_string())?;
            let winrt_device: IDirect3DDevice =
                CreateDirect3D11DeviceFromDXGIDevice(&dxgi).and_then(|device| device.cast()).map_err(|error| error.to_string())?;
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|error| error.to_string())?;
            let item: GraphicsCaptureItem = match &request.target {
                Target::Window { handle, .. } => interop.CreateForWindow(HWND(*handle as usize as *mut _)),
                Target::Display { monitor } | Target::Area { monitor, .. } => {
                    let frame = monitor.frame;
                    let rect = RECT { left: frame.x, top: frame.y, right: frame.x + frame.width, bottom: frame.y + frame.height };
                    interop.CreateForMonitor(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST))
                }
                Target::Portal => return Err("The portal is Linux only".into()),
            }
            .map_err(|error| format!("Graphics Capture: {error}"))?;
            let size = item.Size().map_err(|error| error.to_string())?;
            let surface = (size.Width.max(0) as u32, size.Height.max(0) as u32);
            let crop = match &request.target {
                Target::Area { monitor, area } => crop_for_area(*area, monitor.frame, surface).ok_or("The area is outside its monitor")?,
                _ => Crop { x: 0, y: 0, width: surface.0, height: surface.1 },
            };
            if crop.width < 2 || crop.height < 2 {
                return Err("Nothing to record".into());
            }
            let output = output_size(crop.width, crop.height);
            let input = encoder_input(crop, output);
            let codec = if options.codec == Codec::Hevc && super::capabilities().hevc { Codec::Hevc } else { Codec::H264 };
            let video = VideoSettings {
                input: (input.width, input.height),
                output,
                frame_rate: options.frame_rate,
                bitrate: bitrate(output.0, output.1, options.frame_rate, options.quality, codec),
                hevc: codec == Codec::Hevc,
            };

            let open_stream = || {
                let progress = request.progress.clone();
                let rewrites = request.progress.clone();
                CountingStream::create(
                    &request.path,
                    Box::new(move |count| progress.add_final_bytes(count)),
                    Box::new(move |end| rewrites.note_rewrite(end)),
                )
                    .map_err(|error| format!("The file: {error}"))
            };
            let mut stream = open_stream()?;
            let writer = match device_manager(&device).and_then(|manager| Writer::create(&stream, &video, options.has_audio(), Some(&manager))) {
                Ok(writer) => writer,
                Err(error) => {
                    // Some drivers can't take Direct3D surfaces: copy the
                    // frames to memory instead (slower, works everywhere).
                    // Nothing is written before the first sample, so the
                    // file starts over empty.
                    log::warn!("Encoding from GPU surfaces failed ({error}), copying frames to memory");
                    let _ = stream.Close();
                    stream = open_stream()?;
                    Writer::create(&stream, &video, options.has_audio(), None).map_err(|error| format!("Media Foundation: {error}"))?
                }
            };

            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)
                .map_err(|error| error.to_string())?;
            {
                let events = events.clone();
                pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                    let _ = events.send(Event::Frame);
                    Ok(())
                }))
                .map_err(|error| error.to_string())?;
            }
            let session = pool.CreateCaptureSession(&item).map_err(|error| error.to_string())?;
            let _ = session.SetIsCursorCaptureEnabled(options.shows_cursor);
            // Without the yellow border where Windows allows it (asking
            // first, as Windows 11 wants; older versions fail both calls).
            if let Ok(request) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
                let _ = request.join();
            }
            let _ = session.SetIsBorderRequired(false);
            let interval = UNITS / i64::from(options.frame_rate.max(1));
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: interval });
            session.StartCapture().map_err(|error| format!("Graphics Capture: {error}"))?;

            let mut audio_threads = Vec::new();
            if options.system_audio {
                audio_threads.extend(start_audio(AudioSource::System, shared, events));
            }
            if let Some(id) = &options.microphone {
                audio_threads.extend(start_audio(AudioSource::Microphone(id.clone()), shared, events));
            }

            Ok(Self {
                progress: request.progress.clone(),
                shared: shared.clone(),
                device,
                context,
                winrt_device,
                pool,
                session,
                _item: item,
                pool_size: size,
                crop: input,
                input: (input.width, input.height),
                writer,
                stream,
                slots: FrameSlots { rate: options.frame_rate.max(1), next: 0 },
                picture: None,
                timeline: options.has_audio().then(|| AudioMixTimeline::new(f64::from(SAMPLE_RATE))),
                audio_threads,
                path: request.path.clone(),
                window: match request.target {
                    Target::Window { handle, .. } => Some(handle as usize),
                    _ => None,
                },
            })
        }
    }

    /// Ends the recording once the window recorded is gone. The capture
    /// item's Closed event isn't raised on this thread (it has no message
    /// loop), so the window is looked at directly.
    fn check_window(&mut self) {
        let Some(window) = self.window else { return };
        // SAFETY: IsWindow takes any value and only answers.
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(window as _) } == 0 {
            self.window = None;
            self.progress.end(crate::t!("The window being recorded closed."));
        }
    }

    /// Takes every frame waiting in the pool, keeping the newest.
    fn take_frames(&mut self) {
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Err(error) = self.take_frame(&frame) {
                log::warn!("Dropped a frame: {error}");
            }
            let _ = frame.Close();
        }
    }

    fn take_frame(&mut self, frame: &windows::Graphics::Capture::Direct3D11CaptureFrame) -> windows::core::Result<()> {
        let time = frame.SystemRelativeTime()?.Duration as f64 / UNITS as f64;
        let content = frame.ContentSize()?;
        if content != self.pool_size && content.Width > 0 && content.Height > 0 {
            // A window changed size: frames come at the new size from the
            // next one on; the video keeps its size.
            self.pool.Recreate(&self.winrt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
            self.pool_size = content;
        }
        {
            let mut clock = self.shared.clock.lock().unwrap();
            clock.start(time);
            if clock.position(time).is_none() {
                return Ok(());
            }
        }
        // SAFETY: Direct3D calls on this thread's device with live textures.
        unsafe {
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let source: ID3D11Texture2D = access.GetInterface()?;
            let texture = self.new_texture()?;
            let right = (self.crop.x + self.crop.width).min(content.Width.max(0) as u32);
            let bottom = (self.crop.y + self.crop.height).min(content.Height.max(0) as u32);
            if right <= self.crop.x || bottom <= self.crop.y {
                return Ok(());
            }
            if right - self.crop.x < self.input.0 || bottom - self.crop.y < self.input.1 {
                let mut view: Option<ID3D11RenderTargetView> = None;
                self.device.CreateRenderTargetView(&texture, None, Some(&mut view))?;
                if let Some(view) = view {
                    self.context.ClearRenderTargetView(&view, &[0.0, 0.0, 0.0, 1.0]);
                }
            }
            let region = D3D11_BOX { left: self.crop.x, top: self.crop.y, front: 0, right, bottom, back: 1 };
            self.context.CopySubresourceRegion(&texture, 0, 0, 0, 0, &source, 0, Some(&region));

            let wants_pixels = !self.writer.gpu;
            let wants_still = self.shared.first_frame.lock().unwrap().is_none();
            if wants_pixels || wants_still {
                let pixels = read_texture(&self.device, &self.context, &texture, self.input)?;
                if wants_still {
                    *self.shared.first_frame.lock().unwrap() = still(&pixels, self.input);
                }
                if wants_pixels {
                    self.picture = Some(Picture::Pixels(Arc::new(pixels)));
                    return Ok(());
                }
            }
            self.picture = Some(Picture::Texture(texture));
        }
        Ok(())
    }

    fn new_texture(&self) -> windows::core::Result<ID3D11Texture2D> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: self.input.0,
            Height: self.input.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: a plain texture description on a live device.
        unsafe { self.device.CreateTexture2D(&description, None, Some(&mut texture))? };
        texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
    }

    fn add_audio(&mut self, samples: &[f32], time: f64) {
        let Some(timeline) = &mut self.timeline else { return };
        let Some(position) = self.shared.clock.lock().unwrap().position(time) else { return };
        timeline.add(samples, position);
    }

    /// Writes the video frames due by now (the newest picture again when
    /// nothing changed) and the audio a little behind them.
    fn write_due(&mut self) -> Result<(), String> {
        let Some(picture) = &self.picture else { return Ok(()) };
        let Some(position) = self.shared.clock.lock().unwrap().position(now()) else { return Ok(()) };
        let duration = UNITS / i64::from(self.slots.rate);
        for index in self.slots.due(position) {
            let time = (i128::from(index) * i128::from(UNITS) / i128::from(self.slots.rate)) as i64;
            self.writer.write_video(picture, self.input, time, duration).map_err(|error| error.to_string())?;
        }
        self.write_audio(self.slots.duration() - AUDIO_DELAY)
    }

    fn write_audio(&mut self, until: f64) -> Result<(), String> {
        let Some(timeline) = &mut self.timeline else { return Ok(()) };
        if until <= 0.0 {
            return Ok(());
        }
        let (first, samples) = timeline.take(until);
        if samples.is_empty() {
            return Ok(());
        }
        self.writer.write_audio(first, &samples).map_err(|error| error.to_string())
    }

    /// Stops capturing and closes the file (or just stops, to discard it).
    fn close(mut self, discard: bool) -> Result<f64, String> {
        // The frames up to the moment Stop was pressed.
        let result = if discard { Ok(()) } else { self.write_due() };
        self.shared.stopping.store(true, Ordering::SeqCst);
        let _ = self.session.Close();
        let _ = self.pool.Close();
        for thread in self.audio_threads.drain(..) {
            let _ = thread.join();
        }
        if discard {
            // SAFETY: closing our own byte stream.
            unsafe {
                let _ = self.stream.Close();
            }
            return Ok(0.0);
        }
        result?;
        let duration = self.slots.duration();
        if self.slots.next == 0 {
            // SAFETY: closing our own byte stream.
            unsafe {
                let _ = self.stream.Close();
            }
            let _ = std::fs::remove_file(&self.path);
            return Err(crate::t!("no frames were recorded"));
        }
        self.write_audio(duration)?;
        let finished = self.writer.finish().map_err(|error| error.to_string());
        // SAFETY: closing our own byte stream after the writer let go.
        unsafe {
            let _ = self.stream.Close();
        }
        finished?;
        log::info!("Recorded {duration:.1} s, {} bytes counted final while recording", self.progress.final_bytes());
        Ok(duration)
    }
}

fn create_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let attempt = |flags: D3D11_CREATE_DEVICE_FLAG| -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
        let mut device = None;
        let mut context = None;
        // SAFETY: out pointers to locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        match (device, context) {
            (Some(device), Some(context)) => Ok((device, context)),
            _ => Err(windows::Win32::Foundation::E_POINTER.into()),
        }
    };
    // Video support lets Media Foundation convert on the GPU.
    attempt(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT).or_else(|_| attempt(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
}

fn device_manager(device: &ID3D11Device) -> windows::core::Result<IMFDXGIDeviceManager> {
    let mut token = 0;
    let mut manager = None;
    // SAFETY: out pointers to locals; the device outlives the writer.
    unsafe {
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
        manager.ResetDevice(device, token)?;
        Ok(manager)
    }
}

/// A texture's pixels, BGRA rows without padding.
fn read_texture(device: &ID3D11Device, context: &ID3D11DeviceContext, texture: &ID3D11Texture2D, size: (u32, u32)) -> windows::core::Result<Vec<u8>> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    // SAFETY: a staging copy of a texture of the same size, mapped for
    // reading; rows are copied within the mapped pitch.
    unsafe {
        let mut staging = None;
        device.CreateTexture2D(&description, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let row = size.0 as usize * 4;
        let mut pixels = Vec::with_capacity(row * size.1 as usize);
        for y in 0..size.1 as usize {
            let start = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(start, row));
        }
        context.Unmap(&staging, 0);
        Ok(pixels)
    }
}

/// The captures folder's still: BGRA to RGBA, at most
/// `FIRST_FRAME_EDGE` long.
fn still(pixels: &[u8], size: (u32, u32)) -> Option<image::RgbaImage> {
    let mut rgba = pixels.to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let image = image::RgbaImage::from_raw(size.0, size.1, rgba)?;
    let long = size.0.max(size.1);
    if long <= FIRST_FRAME_EDGE {
        return Some(image);
    }
    let factor = f64::from(FIRST_FRAME_EDGE) / f64::from(long);
    let width = ((f64::from(size.0) * factor).round() as u32).max(1);
    let height = ((f64::from(size.1) * factor).round() as u32).max(1);
    Some(image::imageops::thumbnail(&image, width, height))
}

// MARK: - Media Foundation Sink Writer

pub(crate) struct VideoSettings {
    /// What's handed in (BGRA).
    pub input: (u32, u32),
    /// The video's size.
    pub output: (u32, u32),
    pub frame_rate: u32,
    pub bitrate: u32,
    pub hevc: bool,
}

/// A Sink Writer making a fragmented MP4: a video stream and, optionally,
/// one AAC stream fed 16-bit PCM.
pub(crate) struct Writer {
    sink: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    /// Frames go in as Direct3D surfaces (else as memory).
    gpu: bool,
}

/// `result` with what was being done in its message.
fn with_step<T>(result: windows::core::Result<T>, step: &str) -> windows::core::Result<T> {
    result.map_err(|error| windows::core::Error::new(error.code(), format!("{step}: {}", error.message())))
}

fn pack(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

fn attributes(count: u32) -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: out pointer to a local.
    unsafe { MFCreateAttributes(&mut attributes, count)? };
    attributes.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
}

/// A video media type: `subtype` at `size` and `frame_rate`, progressive,
/// square pixels.
pub(crate) fn video_type(subtype: &GUID, size: (u32, u32), frame_rate: u32) -> windows::core::Result<IMFMediaType> {
    // SAFETY: setting attributes on a new media type.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        media.SetUINT64(&MF_MT_FRAME_SIZE, pack(size.0, size.1))?;
        media.SetUINT64(&MF_MT_FRAME_RATE, pack(frame_rate, 1))?;
        media.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        media.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        Ok(media)
    }
}

/// 48 kHz stereo audio: AAC at 128 kbit/s, or the 16-bit PCM it's fed.
pub(crate) fn audio_type(aac: bool) -> windows::core::Result<IMFMediaType> {
    // SAFETY: setting attributes on a new media type.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AudioMixTimeline::CHANNELS as u32)?;
        if aac {
            media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AUDIO_BITRATE / 8)?;
            media.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        } else {
            media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            let block = AudioMixTimeline::CHANNELS as u32 * 2;
            media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
            media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * block)?;
        }
        Ok(media)
    }
}

impl Writer {
    pub(crate) fn create(stream: &IMFByteStream, video: &VideoSettings, audio: bool, manager: Option<&IMFDXGIDeviceManager>) -> windows::core::Result<Self> {
        // SAFETY: Media Foundation calls with media types built here.
        unsafe {
            let settings = attributes(4)?;
            settings.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_FMPEG4)?;
            settings.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            if let Some(manager) = manager {
                settings.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, manager)?;
            }
            let sink = MFCreateSinkWriterFromURL(PCWSTR::null(), stream, &settings)?;

            let subtype = if video.hevc { MFVideoFormat_HEVC } else { MFVideoFormat_H264 };
            let gop = video.frame_rate * FRAGMENT_SECONDS;
            let output = video_type(&subtype, video.output, video.frame_rate)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, video.bitrate)?;
            output.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, gop)?;
            if !video.hevc {
                output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            }
            let video_stream = with_step(sink.AddStream(&output), "video stream")?;
            let input = video_type(&MFVideoFormat_RGB32, video.input, video.frame_rate)?;
            if manager.is_none() {
                input.SetUINT32(&MF_MT_DEFAULT_STRIDE, video.input.0 * 4)?;
            }
            // A keyframe, and so a fragment, at least every two seconds.
            let encoding = attributes(1)?;
            encoding.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop)?;
            with_step(sink.SetInputMediaType(video_stream, &input, &encoding), "video input")?;

            let audio_stream = if audio {
                let stream = with_step(sink.AddStream(&audio_type(true)?), "audio stream")?;
                with_step(sink.SetInputMediaType(stream, &audio_type(false)?, None), "audio input")?;
                Some(stream)
            } else {
                None
            };
            with_step(sink.BeginWriting(), "starting")?;
            Ok(Self { sink, video: video_stream, audio: audio_stream, gpu: manager.is_some() })
        }
    }

    fn write_video(&self, picture: &Picture, size: (u32, u32), time: i64, duration: i64) -> windows::core::Result<()> {
        // SAFETY: Media Foundation calls; memory buffers are locked only
        // while copying into them.
        unsafe {
            let buffer = match picture {
                Picture::Texture(texture) => {
                    let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)?;
                    let length = buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
                    buffer.SetCurrentLength(length)?;
                    buffer
                }
                Picture::Pixels(pixels) => {
                    let length = (size.0 * size.1 * 4) as usize;
                    memory_buffer(&pixels[..length.min(pixels.len())])?
                }
            };
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            self.sink.WriteSample(self.video, &sample)
        }
    }

    /// Mixed f32 stereo from frame `first` on, as 16-bit PCM.
    fn write_audio(&self, first: i64, samples: &[f32]) -> windows::core::Result<()> {
        let Some(stream) = self.audio else { return Ok(()) };
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for value in samples {
            bytes.extend_from_slice(&((value.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes());
        }
        let frames = (samples.len() / AudioMixTimeline::CHANNELS) as i64;
        let rate = i64::from(SAMPLE_RATE);
        // SAFETY: Media Foundation calls on a buffer filled here.
        unsafe {
            let sample = MFCreateSample()?;
            sample.AddBuffer(&memory_buffer(&bytes)?)?;
            sample.SetSampleTime(first * UNITS / rate)?;
            sample.SetSampleDuration(frames * UNITS / rate)?;
            self.sink.WriteSample(stream, &sample)
        }
    }

    fn finish(&self) -> windows::core::Result<()> {
        // SAFETY: the writer's last call.
        unsafe { self.sink.Finalize() }
    }
}

/// A Media Foundation memory buffer holding `bytes`.
pub(crate) fn memory_buffer(bytes: &[u8]) -> windows::core::Result<IMFMediaBuffer> {
    // SAFETY: the buffer is locked while `bytes` (no longer than it) is
    // copied in.
    unsafe {
        let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
        let mut data = std::ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(bytes.len() as u32)?;
        Ok(buffer)
    }
}

// MARK: - The file, and which of its bytes are final

/// What to do with one write of the MP4 sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WritePlan {
    /// At the end of the file: written; this many more bytes are final.
    Append(u64),
    /// Into the header (everything before the first fragment), after the
    /// fragments started: written, and the bytes before the header's end
    /// are sent again at Stop. At Finalize the sink fills in the movie
    /// header's duration this way, which Explorer and some players read.
    Header,
    /// Anywhere else: written, and nothing more counts as final (the rest
    /// uploads after Stop).
    Rewrite,
}

/// Which bytes of the MP4 are final: everything appended, as long as the
/// sink only ever goes back into the header.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct AppendLedger {
    end: u64,
    /// Where the first fragment (`moof`) starts.
    header_end: Option<u64>,
    rewrites: bool,
}

impl AppendLedger {
    /// Plans a write of `length` bytes at `offset`; `starts_fragment` when
    /// they begin with a `moof` box.
    pub(crate) fn plan(&mut self, offset: u64, length: u64, starts_fragment: bool) -> WritePlan {
        if offset == self.end {
            if starts_fragment && self.header_end.is_none() {
                self.header_end = Some(offset);
            }
            self.end += length;
            return WritePlan::Append(if self.rewrites { 0 } else { length });
        }
        if self.header_end.is_some_and(|header_end| offset + length <= header_end) {
            return WritePlan::Header;
        }
        self.rewrites = true;
        WritePlan::Rewrite
    }
}

/// Whether `data` begins with a box of type `moof`.
fn starts_fragment(data: &[u8]) -> bool {
    data.get(4..8) == Some(b"moof".as_slice())
}

/// Media Foundation's fragmented MP4 sink writes each `tfhd` 4 bytes
/// longer than its flags say (flags 1, base data offset only, then 4 zero
/// bytes). Apple's players (Safari, iPhone, QuickTime) refuse such a file
/// with error -12842; others skip the bytes. They become what they're
/// placed as: a sample description index, set to 1 (flag 2). Works on
/// `data` starting with a `moof` box; anything it doesn't recognize is
/// left alone. Returns how many headers it changed.
pub(crate) fn fix_fragment_headers(data: &mut [u8]) -> usize {
    fn size_at(data: &[u8], at: usize) -> Option<usize> {
        let bytes: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
        let size = u32::from_be_bytes(bytes) as usize;
        (size >= 8 && at + size <= data.len()).then_some(size)
    }
    let Some(moof_size) = size_at(data, 0).filter(|_| starts_fragment(data)) else { return 0 };
    let mut fixed = 0;
    let mut at = 8;
    while let Some(size) = size_at(data, at).filter(|size| at + size <= moof_size) {
        if &data[at + 4..at + 8] == b"traf" {
            let mut inner = at + 8;
            while let Some(inner_size) = size_at(data, inner).filter(|inner_size| inner + inner_size <= at + size) {
                // size 28: header 8, version and flags 4, track 4, base
                // offset 8, and the 4 bytes the flags don't account for.
                if &data[inner + 4..inner + 8] == b"tfhd" && inner_size == 28 && data[inner + 8..inner + 12] == [0, 0, 0, 1] {
                    data[inner + 11] = 3;
                    data[inner + 24..inner + 28].copy_from_slice(&1u32.to_be_bytes());
                    fixed += 1;
                }
                inner += inner_size;
            }
        }
        at += size;
    }
    fixed
}

/// A file byte stream that tells `on_final` about bytes appended for good
/// and `on_header` about a write into the header, with where it ends (see
/// `AppendLedger`). Writes are made synchronously (the asynchronous
/// ones complete through Media Foundation's work queue right after).
#[implement(IMFByteStream)]
pub(crate) struct CountingStream {
    inner: IMFByteStream,
    ledger: Mutex<AppendLedger>,
    /// Byte counts of finished asynchronous writes, for `EndWrite`.
    written: Mutex<VecDeque<u32>>,
    on_final: Box<dyn Fn(u64) + Send + Sync>,
    on_header: Box<dyn Fn(u64) + Send + Sync>,
}

impl CountingStream {
    pub(crate) fn create(
        path: &Path,
        on_final: Box<dyn Fn(u64) + Send + Sync>,
        on_header: Box<dyn Fn(u64) + Send + Sync>,
    ) -> windows::core::Result<IMFByteStream> {
        // SAFETY: opening a file byte stream on a path we own.
        let inner = unsafe {
            MFCreateFile(MF_ACCESSMODE_READWRITE, MF_OPENMODE_DELETE_IF_EXIST, MF_FILEFLAGS_NONE, &HSTRING::from(path.as_os_str()))?
        };
        Ok(Self { inner, ledger: Mutex::new(AppendLedger::default()), written: Mutex::new(VecDeque::new()), on_final, on_header }.into())
    }

    fn write_now(&self, data: *const u8, length: u32) -> windows::core::Result<u32> {
        // SAFETY: the caller's buffer of `length` bytes, forwarded to the
        // file stream (or skipped over).
        unsafe {
            let mut bytes = std::borrow::Cow::Borrowed(std::slice::from_raw_parts(data, length as usize));
            if starts_fragment(&bytes) {
                fix_fragment_headers(bytes.to_mut());
            }
            let bytes = &bytes[..];
            let offset = self.inner.GetCurrentPosition()?;
            let plan = self.ledger.lock().unwrap().plan(offset, u64::from(length), starts_fragment(bytes));
            match plan {
                WritePlan::Header => {
                    log::debug!("The MP4 writer filled in the header ({length} bytes at {offset})");
                    let written = self.inner.Write(bytes)?;
                    (self.on_header)(offset + u64::from(length));
                    Ok(written)
                }
                WritePlan::Rewrite => {
                    log::warn!("The MP4 writer went back to byte {offset}: the rest uploads after Stop");
                    self.inner.Write(bytes)
                }
                WritePlan::Append(count) => {
                    let written = self.inner.Write(bytes)?;
                    if written != length {
                        // A short write leaves the end somewhere the ledger
                        // doesn't know: count nothing more.
                        self.ledger.lock().unwrap().rewrites = true;
                        return Ok(written);
                    }
                    if count > 0 {
                        (self.on_final)(count);
                    }
                    Ok(written)
                }
            }
        }
    }
}

impl IMFByteStream_Impl for CountingStream_Impl {
    fn GetCapabilities(&self) -> windows::core::Result<u32> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.GetCapabilities() }
    }

    fn GetLength(&self) -> windows::core::Result<u64> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.GetLength() }
    }

    fn SetLength(&self, length: u64) -> windows::core::Result<()> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.SetLength(length) }
    }

    fn GetCurrentPosition(&self) -> windows::core::Result<u64> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.GetCurrentPosition() }
    }

    fn SetCurrentPosition(&self, position: u64) -> windows::core::Result<()> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.SetCurrentPosition(position) }
    }

    fn IsEndOfStream(&self) -> windows::core::Result<BOOL> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.IsEndOfStream() }
    }

    fn Read(&self, data: *mut u8, length: u32, read: *mut u32) -> windows::core::Result<()> {
        // SAFETY: forwarding the caller's buffer and out pointer.
        unsafe { self.inner.Read(std::slice::from_raw_parts_mut(data, length as usize), read) }
    }

    fn BeginRead(&self, data: *mut u8, length: u32, callback: Ref<IMFAsyncCallback>, state: Ref<windows::core::IUnknown>) -> windows::core::Result<()> {
        // SAFETY: forwarding to the file stream, which completes it.
        unsafe { self.inner.BeginRead(std::slice::from_raw_parts_mut(data, length as usize), callback.as_ref(), state.as_ref()) }
    }

    fn EndRead(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<u32> {
        // SAFETY: the result came from the file stream's BeginRead.
        unsafe { self.inner.EndRead(result.as_ref()) }
    }

    fn Write(&self, data: *const u8, length: u32) -> windows::core::Result<u32> {
        self.write_now(data, length)
    }

    fn BeginWrite(&self, data: *const u8, length: u32, callback: Ref<IMFAsyncCallback>, state: Ref<windows::core::IUnknown>) -> windows::core::Result<()> {
        let written = self.write_now(data, length)?;
        self.written.lock().unwrap().push_back(written);
        // SAFETY: an already finished operation, reported on Media
        // Foundation's work queue as the interface expects.
        unsafe {
            let result = MFCreateAsyncResult(None, callback.as_ref(), state.as_ref())?;
            MFInvokeCallback(&result)
        }
    }

    fn EndWrite(&self, _result: Ref<IMFAsyncResult>) -> windows::core::Result<u32> {
        Ok(self.written.lock().unwrap().pop_front().unwrap_or(0))
    }

    fn Seek(&self, origin: MFBYTESTREAM_SEEK_ORIGIN, offset: i64, flags: u32) -> windows::core::Result<u64> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.Seek(origin, offset, flags) }
    }

    fn Flush(&self) -> windows::core::Result<()> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.Flush() }
    }

    fn Close(&self) -> windows::core::Result<()> {
        // SAFETY: forwarding to the file stream.
        unsafe { self.inner.Close() }
    }
}

// MARK: - Audio

enum AudioSource {
    /// What the default output device plays (WASAPI loopback).
    System,
    /// A capture endpoint, by ID.
    Microphone(String),
}

/// Opens a source and starts its thread; logs and returns none when it
/// can't be opened (the recording goes on without it).
fn start_audio(source: AudioSource, shared: &Arc<Shared>, events: &Sender<Event>) -> Option<JoinHandle<()>> {
    let (ready_sender, ready) = mpsc::channel();
    let shared = shared.clone();
    let events = events.clone();
    let microphone = matches!(source, AudioSource::Microphone(_));
    let thread = std::thread::Builder::new()
        .name("recording audio".into())
        .spawn(move || {
            let _com = Com::init();
            match open_audio(&source) {
                Ok((client, capture)) => {
                    let _ = ready_sender.send(Ok(()));
                    capture_audio(&client, &capture, microphone, &shared, &events);
                    // SAFETY: stopping our own client.
                    unsafe {
                        let _ = client.Stop();
                    }
                }
                Err(error) => {
                    let _ = ready_sender.send(Err(error));
                }
            }
        })
        .ok()?;
    match ready.recv() {
        Ok(Ok(())) => Some(thread),
        Ok(Err(error)) => {
            let name = if microphone { "microphone" } else { "system audio" };
            log::warn!("Recording without the {name}: {error}");
            let _ = thread.join();
            None
        }
        Err(_) => None,
    }
}

fn device_enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY: creating the system's device enumerator.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn open_audio(source: &AudioSource) -> windows::core::Result<(IAudioClient, IAudioCaptureClient)> {
    // SAFETY: WASAPI calls with a format description that lives through
    // Initialize.
    unsafe {
        let enumerator = device_enumerator()?;
        let (device, loopback): (IMMDevice, bool) = match source {
            AudioSource::System => (enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?, true),
            AudioSource::Microphone(id) => (enumerator.GetDevice(&HSTRING::from(id.as_str()))?, false),
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let channels = AudioMixTimeline::CHANNELS as u16;
        // WAVE_FORMAT_IEEE_FLOAT: Windows converts whatever the device runs
        // at to this (AUTOCONVERTPCM).
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: channels,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(channels) * 4,
            nBlockAlign: channels * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if loopback {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // A 200 ms buffer, read every 10 ms.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok((client, capture))
    }
}

fn capture_audio(client: &IAudioClient, capture: &IAudioCaptureClient, microphone: bool, shared: &Shared, events: &Sender<Event>) {
    let _ = client;
    let channels = AudioMixTimeline::CHANNELS;
    while !shared.stopping.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
        loop {
            // SAFETY: the packet is copied out before it's released.
            let packet = unsafe {
                match capture.GetNextPacketSize() {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                let mut time = 0;
                if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut time)).is_err() {
                    break;
                }
                let count = frames as usize * channels;
                let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    vec![0.0; count]
                } else {
                    std::slice::from_raw_parts(data as *const f32, count).to_vec()
                };
                let _ = capture.ReleaseBuffer(frames);
                (samples, time as f64 / UNITS as f64)
            };
            if microphone && shared.microphone_muted.load(Ordering::SeqCst) {
                continue;
            }
            let (samples, time) = packet;
            if events.send(Event::Audio { samples, time }).is_err() {
                return;
            }
        }
    }
}

fn list_microphones() -> windows::core::Result<Vec<Microphone>> {
    // SAFETY: WASAPI enumeration; strings from COM are freed after copying.
    unsafe {
        let devices = device_enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut list = Vec::new();
        for index in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(index) else { continue };
            let Ok(id) = device.GetId() else { continue };
            let id_text = id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id.0 as *const _));
            let name = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                .ok()
                .and_then(|mut value| {
                    let text = PropVariantToStringAlloc(&value).ok().map(|text| {
                        let string = text.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(text.0 as *const _));
                        string
                    });
                    let _ = PropVariantClear(&mut value);
                    text
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| id_text.clone());
            list.push(Microphone { id: id_text, name });
        }
        Ok(list)
    }
}

// MARK: - What this PC has

/// HEVC can be recorded: an encoder exists and the fragmented MP4 sink
/// takes it (Windows 11's doesn't: `BeginWriting` fails with
/// MF_E_INVALIDMEDIATYPE for HEVC while a plain MP4 takes it). Tried
/// with a Sink Writer on a scratch file, off the caller's thread.
fn hevc_works() -> bool {
    if !hevc_encoder_exists() {
        return false;
    }
    let probe = std::thread::spawn(|| {
        let _com = Com::init();
        let _media = MediaFoundation::start();
        let path = std::env::temp_dir().join(format!("aktar-hevc-probe-{}.mp4", std::process::id()));
        let video = VideoSettings { input: (640, 360), output: (640, 360), frame_rate: 30, bitrate: 1_000_000, hevc: true };
        let works = CountingStream::create(&path, Box::new(|_| {}), Box::new(|_| {})).and_then(|stream| {
            let writer = Writer::create(&stream, &video, true, None);
            // SAFETY: closing our own stream once the writer is done with it.
            unsafe {
                let _ = stream.Close();
            }
            writer
        });
        let _ = std::fs::remove_file(&path);
        if let Err(error) = &works {
            log::info!("No HEVC recording: {error}");
        }
        works.is_ok()
    });
    probe.join().unwrap_or(false)
}

/// An HEVC encoder transform (hardware or Microsoft's, which comes with
/// the HEVC Video Extensions).
fn hevc_encoder_exists() -> bool {
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_HEVC };
    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the returned array is released item by item and freed.
    unsafe {
        let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_ASYNCMFT.0 | MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
        if MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(&output), &mut activates, &mut count).is_err() {
            return false;
        }
        if !activates.is_null() {
            for item in std::slice::from_raw_parts_mut(activates, count as usize) {
                drop(item.take());
            }
            CoTaskMemFree(Some(activates as *const _));
        }
    }
    count > 0
}

/// The fastest refresh rate of any monitor (0 when unknown).
fn max_refresh_rate() -> f64 {
    let mut best = 0u32;
    // SAFETY: Win32 calls with sized out structs.
    unsafe {
        let mut index = 0;
        loop {
            let mut display = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            if !EnumDisplayDevicesW(PCWSTR::null(), index, &mut display, 0).as_bool() {
                break;
            }
            index += 1;
            let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            if EnumDisplaySettingsW(PCWSTR(display.DeviceName.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() && mode.dmDisplayFrequency > 1 {
                best = best.max(mode.dmDisplayFrequency);
            }
        }
    }
    f64::from(best)
}

// MARK: - Helpers

/// Seconds of the performance counter (what capture frames and audio
/// packets are stamped with).
fn now() -> f64 {
    let mut counter = 0;
    let mut frequency = 0;
    // SAFETY: out pointers to locals.
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    counter as f64 / frequency.max(1) as f64
}

/// COM for this thread (multithreaded), undone when dropped.
struct Com(bool);

impl Com {
    fn init() -> Self {
        // SAFETY: paired with CoUninitialize on drop when it succeeded.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Media Foundation, started for as long as this lives.
pub(crate) struct MediaFoundation(bool);

impl MediaFoundation {
    pub(crate) fn start() -> Self {
        // SAFETY: paired with MFShutdown on drop when it succeeded.
        Self(unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).is_ok() })
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful MFStartup above.
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::captures::overlay::Area;

    #[test]
    fn appends_count_as_final() {
        let mut ledger = AppendLedger::default();
        assert_eq!(ledger.plan(0, 24, false), WritePlan::Append(24));
        assert_eq!(ledger.plan(24, 733, false), WritePlan::Append(733));
        assert_eq!(ledger.plan(757, 224, true), WritePlan::Append(224));
        assert_eq!(ledger.plan(981, 0, false), WritePlan::Append(0));
        assert_eq!(ledger.plan(981, 10, false), WritePlan::Append(10));
    }

    #[test]
    fn the_duration_patch_goes_into_the_header() {
        // What Media Foundation's FMPEG4 sink does at Finalize (seen on
        // Windows 11 26300): the movie header again, then the index.
        let mut ledger = AppendLedger::default();
        assert_eq!(ledger.plan(0, 757, false), WritePlan::Append(757));
        assert_eq!(ledger.plan(757, 1000, true), WritePlan::Append(1000));
        assert_eq!(ledger.plan(91, 120, false), WritePlan::Header);
        assert_eq!(ledger.plan(1757, 88, false), WritePlan::Append(88));
    }

    #[test]
    fn a_write_elsewhere_stops_counting() {
        let mut ledger = AppendLedger::default();
        assert_eq!(ledger.plan(0, 100, false), WritePlan::Append(100));
        // Before any fragment there's no header to keep.
        assert_eq!(ledger.plan(20, 8, false), WritePlan::Rewrite);
        assert_eq!(ledger.plan(100, 50, true), WritePlan::Append(0));
        let mut ledger = AppendLedger::default();
        assert_eq!(ledger.plan(0, 100, false), WritePlan::Append(100));
        assert_eq!(ledger.plan(100, 100, true), WritePlan::Append(100));
        // Into a fragment, or across the header's end.
        assert_eq!(ledger.plan(150, 8, false), WritePlan::Rewrite);
        let mut ledger = AppendLedger::default();
        assert_eq!(ledger.plan(0, 100, false), WritePlan::Append(100));
        assert_eq!(ledger.plan(100, 100, true), WritePlan::Append(100));
        assert_eq!(ledger.plan(96, 8, false), WritePlan::Rewrite);
        // A gap is no append either.
        assert_eq!(AppendLedger::default().plan(10, 5, false), WritePlan::Rewrite);
    }

    #[test]
    fn fragment_headers_get_their_missing_flag() {
        // A moof as Media Foundation writes it: mfhd, then a traf whose
        // tfhd (flags 1) carries 4 bytes more than its flags say.
        let mut tfhd = vec![0, 0, 0, 28];
        tfhd.extend_from_slice(b"tfhd");
        tfhd.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
        tfhd.extend_from_slice(&0x636u64.to_be_bytes());
        tfhd.extend_from_slice(&[0, 0, 0, 0]);
        let mut traf = ((8 + tfhd.len()) as u32).to_be_bytes().to_vec();
        traf.extend_from_slice(b"traf");
        traf.extend_from_slice(&tfhd);
        let mfhd = [0, 0, 0, 16, b'm', b'f', b'h', b'd', 0, 0, 0, 0, 0, 0, 0, 1];
        let mut moof = ((8 + mfhd.len() + traf.len()) as u32).to_be_bytes().to_vec();
        moof.extend_from_slice(b"moof");
        moof.extend_from_slice(&mfhd);
        moof.extend_from_slice(&traf);
        moof.extend_from_slice(b"\0\0\0\x08mdat");
        let before = moof.clone();
        assert_eq!(fix_fragment_headers(&mut moof), 1);
        let tfhd_at = 8 + 16 + 8;
        assert_eq!(&moof[tfhd_at + 8..tfhd_at + 12], &[0, 0, 0, 3], "base data offset and sample description index");
        assert_eq!(&moof[tfhd_at + 24..tfhd_at + 28], &[0, 0, 0, 1]);
        assert_eq!(&moof[tfhd_at + 12..tfhd_at + 24], &before[tfhd_at + 12..tfhd_at + 24], "track and offset kept");
        assert_eq!(moof.len(), before.len());
        // Fixed once; a tfhd that's already right, or anything else, stays.
        assert_eq!(fix_fragment_headers(&mut moof), 0);
        let mut other = b"\0\0\0\x10ftypmp42\0\0\0\0".to_vec();
        assert_eq!(fix_fragment_headers(&mut other), 0);
        let mut cut = before[..30].to_vec();
        assert_eq!(fix_fragment_headers(&mut cut), 0, "a moof cut short is left alone");
    }

    #[test]
    fn fragments_are_recognized() {
        assert!(starts_fragment(b"\0\0\x01\x70moofxxxx"));
        assert!(!starts_fragment(b"\0\0\0\x18ftyp"));
        assert!(!starts_fragment(b"moo"));
    }

    #[test]
    fn frame_slots_follow_the_clock() {
        let mut slots = FrameSlots { rate: 60, next: 0 };
        assert_eq!(slots.due(0.0), 0..1);
        assert_eq!(slots.due(0.01), 1..1);
        assert_eq!(slots.due(0.05), 1..4);
        assert!((slots.duration() - 4.0 / 60.0).abs() < 1e-9);
    }

    #[test]
    fn frame_slots_skip_a_long_stall() {
        let mut slots = FrameSlots { rate: 30, next: 0 };
        assert_eq!(slots.due(0.0), 0..1);
        assert_eq!(slots.due(5.0), 150..151);
        assert_eq!(slots.next, 151);
    }

    #[test]
    fn area_crops_its_monitor() {
        let monitor = Area { x: -1920, y: 0, width: 1920, height: 1080 };
        let area = Area { x: -1820, y: 50, width: 301, height: 201 };
        let crop = crop_for_area(area, monitor, (1920, 1080)).unwrap();
        assert_eq!(crop, Crop { x: 100, y: 50, width: 301, height: 201 });
        // Cut to even sides; no scaling needed.
        assert_eq!(encoder_input(crop, output_size(301, 201)), Crop { x: 100, y: 50, width: 300, height: 200 });
    }

    #[test]
    fn area_past_the_edge_is_clipped() {
        let monitor = Area { x: 0, y: 0, width: 1000, height: 800 };
        let crop = crop_for_area(Area { x: 900, y: 700, width: 400, height: 400 }, monitor, (1000, 800)).unwrap();
        assert_eq!(crop, Crop { x: 900, y: 700, width: 100, height: 100 });
        assert!(crop_for_area(Area { x: 2000, y: 0, width: 10, height: 10 }, monitor, (1000, 800)).is_none());
    }

    #[test]
    fn surface_in_other_pixels_scales_the_crop() {
        let monitor = Area { x: 0, y: 0, width: 1000, height: 500 };
        let crop = crop_for_area(Area { x: 100, y: 100, width: 200, height: 100 }, monitor, (2000, 1000)).unwrap();
        assert_eq!(crop, Crop { x: 200, y: 200, width: 400, height: 200 });
    }

    #[test]
    fn larger_than_4k_is_scaled_by_the_encoder() {
        let crop = Crop { x: 0, y: 0, width: 5120, height: 2880 };
        let output = output_size(5120, 2880);
        assert_eq!(output, (3840, 2160));
        assert_eq!(encoder_input(crop, output), crop);
    }

    #[test]
    fn the_still_is_rgba_and_small() {
        let pixels = [1u8, 2, 3, 0].repeat(4);
        let image = still(&pixels, (2, 2)).unwrap();
        assert_eq!(image.get_pixel(0, 0).0, [3, 2, 1, 255]);
        let big = vec![0u8; 2560 * 10 * 4];
        assert_eq!(still(&big, (2560, 10)).unwrap().dimensions(), (1280, 5));
    }
}
