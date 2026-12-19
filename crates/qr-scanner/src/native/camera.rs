//! NDK Camera2 (C API) + `AImageReader`: streams the Y (luma) plane as grayscale frames.
//!
//! Structure: every native handle is wrapped in a tiny RAII type (`Manager`, `Metadata`,
//! `Device`, `Reader`, `Session`, ...) that owns the pointer and releases it in `Drop`.
//! Each `unsafe` block states why the call is sound. [`Camera`] holds the handles in an order
//! that makes Rust's field drop order the correct NDK teardown order.
//!
//! Frames arrive on a camera thread in [`on_image`]: the Y plane is copied (row padding
//! removed), rotated upright by the sensor orientation, and published as the latest frame.
//! Older, unconsumed frames are replaced, so a slow consumer never builds a backlog.

use std::{
    ffi::{CStr, CString, c_void},
    ptr::{self, NonNull},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
    },
    time::Instant,
};

use ndk_sys::*;

use crate::frame::Frame;

// ndk-sys links `mediandk` (feature `media`) but not the camera library.
// SAFETY: an empty `extern` block declares no symbols, so there is no ABI contract to violate;
// it only asks the linker to add `libcamera2ndk.so`, which ships with every Android NDK sysroot
// (API 24+; this app's minSdk is 26) and defines the `ACamera*` functions declared by `ndk-sys`.
#[link(name = "camera2ndk")]
unsafe extern "C" {}

const YUV_420_888: i32 = 35; // AIMAGE_FORMAT_YUV_420_888
const MAX_WIDTH: i32 = 1280;
const MAX_IMAGES: i32 = 3;
/// `acamera_metadata_type` values from NdkCameraMetadataTags.h.
const TYPE_BYTE: u32 = ACAMERA_TYPE_BYTE as u32;
const TYPE_INT32: u32 = ACAMERA_TYPE_INT32 as u32;

fn cam(s: camera_status_t, what: &str) -> Result<(), String> {
    if s == camera_status_t::ACAMERA_OK { Ok(()) } else { Err(format!("{what}: camera_status {}", s.0)) }
}

fn media(s: media_status_t, what: &str) -> Result<(), String> {
    if s == media_status_t::AMEDIA_OK { Ok(()) } else { Err(format!("{what}: media_status {}", s.0)) }
}

// ───────────────────────── state shared with the camera threads ─────────────────────────

struct Shared {
    latest: Mutex<Option<Arc<Frame>>>,
    seq: AtomicU64,
    /// Called on the camera thread for each new frame (wakes the UI, feeds the decoder).
    on_frame: Box<dyn Fn(Arc<Frame>) + Send + Sync>,
    /// Clockwise rotation (0/90/180/270) that makes the image upright.
    rotation: AtomicI32,
    /// Cleared when the system disconnects the camera (e.g. app went to background).
    alive: AtomicBool,
}

/// Owns one strong count of `Arc<Shared>` as a raw pointer so it can be passed to C callbacks
/// as their `context`. Declared as the last field of [`Camera`] so it is released after every
/// object that can still call back.
struct SharedCtx(*const Shared);

impl SharedCtx {
    fn new(shared: &Arc<Shared>) -> Self {
        SharedCtx(Arc::into_raw(Arc::clone(shared)))
    }
    fn as_context(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for SharedCtx {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `Arc::into_raw` in `new` and is released exactly once here.
        drop(unsafe { Arc::from_raw(self.0) });
    }
}

/// # Safety
/// `ctx` must be the pointer produced by [`SharedCtx::as_context`] and the owning `SharedCtx`
/// must still be alive. That holds for every callback because `Camera` drops the objects that
/// invoke callbacks (device, session, reader) before it drops its `SharedCtx`.
unsafe fn shared_from<'a>(ctx: *mut c_void) -> Option<&'a Shared> {
    // SAFETY: upheld by the caller (see above); a null `ctx` yields `None`.
    unsafe { (ctx as *const Shared).as_ref() }
}

unsafe extern "C" fn on_disconnected(ctx: *mut c_void, _dev: *mut ACameraDevice) {
    log::warn!("camera disconnected");
    // SAFETY: `ctx` is the context we registered with `ACameraManager_openCamera`.
    if let Some(s) = unsafe { shared_from(ctx) } {
        s.alive.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn on_error(ctx: *mut c_void, _dev: *mut ACameraDevice, code: i32) {
    log::error!("camera error {code}");
    // SAFETY: `ctx` is the context we registered with `ACameraManager_openCamera`.
    if let Some(s) = unsafe { shared_from(ctx) } {
        s.alive.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn on_session_state(_ctx: *mut c_void, _session: *mut ACameraCaptureSession) {}

// SAFETY (callback contract): the callbacks in this file are `unsafe extern "C" fn` only because
// the NDK's callback types demand that signature. The NDK calls them on its own threads with the
// `context` we registered and (for `on_image`) a live `reader`. A panic inside an `extern "C" fn`
// aborts the process instead of unwinding into C (defined behaviour since Rust 1.81), so even an
// unexpected panic cannot cause undefined behaviour; the code in them avoids panicking paths.
unsafe extern "C" fn on_image(ctx: *mut c_void, reader: *mut AImageReader) {
    // SAFETY: `ctx` is the context registered via `AImageReader_setImageListener`; the reader
    // is deleted (which stops these callbacks) before the `SharedCtx` is released.
    let Some(shared) = (unsafe { shared_from(ctx) }) else { return };
    let captured = Instant::now();

    let mut image: *mut AImage = ptr::null_mut();
    // SAFETY: `reader` is the live reader that invoked us; `image` is a valid out-pointer.
    let status = unsafe { AImageReader_acquireLatestImage(reader, &mut image) };
    let Some(image) = NonNull::new(image).filter(|_| status == media_status_t::AMEDIA_OK) else {
        return;
    };
    let image = AcquiredImage(image);

    if let Some((gray, w, h)) = image.copy_y_plane_rotated(shared.rotation.load(Ordering::Relaxed)) {
        let seq = shared.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let frame = Arc::new(Frame { width: w, height: h, gray, seq, captured });
        *shared.latest.lock().unwrap() = Some(Arc::clone(&frame));
        (shared.on_frame)(frame);
    }
}

/// An `AImage` acquired from the reader; deleted (returned to the reader) on drop.
struct AcquiredImage(NonNull<AImage>);

impl AcquiredImage {
    /// Copies plane 0 (Y) into a tightly packed buffer rotated clockwise by `rotation` degrees.
    fn copy_y_plane_rotated(&self, rotation: i32) -> Option<(Vec<u8>, usize, usize)> {
        let img = self.0.as_ptr();
        let (mut w, mut h, mut stride, mut len) = (0i32, 0i32, 0i32, 0i32);
        let mut data: *mut u8 = ptr::null_mut();
        // SAFETY: `img` is a valid, not-yet-deleted AImage (owned by `self`); every out-pointer
        // refers to a live local. On failure the outputs keep their zero/null initial values,
        // which the checks below reject.
        unsafe {
            AImage_getWidth(img, &mut w);
            AImage_getHeight(img, &mut h);
            AImage_getPlaneRowStride(img, 0, &mut stride);
            AImage_getPlaneData(img, 0, &mut data, &mut len);
        }
        // The last row only needs `w` bytes, not a full stride.
        let needed = i64::from(stride) * i64::from(h - 1) + i64::from(w);
        if data.is_null() || w <= 0 || h <= 0 || stride < w || i64::from(len) < needed {
            return None;
        }
        // SAFETY: `data` is non-null and the NDK guarantees `len` readable bytes for this plane
        // while the image is alive (it is: we hold `self`). The slice is only used inside this
        // function, before the image is dropped, and is checked above to cover every byte that
        // `rotate_copy` indexes (`(h-1)*stride + w`).
        let src = unsafe { std::slice::from_raw_parts(data, len as usize) };
        Some(rotate_copy(src, w as usize, h as usize, stride as usize, rotation))
    }
}

impl Drop for AcquiredImage {
    fn drop(&mut self) {
        // SAFETY: the image was acquired from the reader and is released exactly once.
        unsafe { AImage_delete(self.0.as_ptr()) };
    }
}

/// Copies a strided Y plane into a packed buffer rotated clockwise by `rot` degrees.
/// Returns `(pixels, width, height)` of the rotated image. Safe code only.
fn rotate_copy(src: &[u8], w: usize, h: usize, stride: usize, rot: i32) -> (Vec<u8>, usize, usize) {
    let rows = || (0..h).map(|y| (y, &src[y * stride..y * stride + w]));
    match rot {
        90 => {
            let mut dst = vec![0u8; w * h];
            for (y, row) in rows() {
                for (x, &v) in row.iter().enumerate() {
                    dst[x * h + (h - 1 - y)] = v;
                }
            }
            (dst, h, w)
        }
        180 => {
            let mut dst = vec![0u8; w * h];
            for (y, row) in rows() {
                for (x, &v) in row.iter().enumerate() {
                    dst[(h - 1 - y) * w + (w - 1 - x)] = v;
                }
            }
            (dst, w, h)
        }
        270 => {
            let mut dst = vec![0u8; w * h];
            for (y, row) in rows() {
                for (x, &v) in row.iter().enumerate() {
                    dst[(w - 1 - x) * h + y] = v;
                }
            }
            (dst, h, w)
        }
        _ => {
            let mut dst = Vec::with_capacity(w * h);
            for (_, row) in rows() {
                dst.extend_from_slice(row);
            }
            (dst, w, h)
        }
    }
}

// ───────────────────────────── RAII wrappers for native handles ─────────────────────────────

struct Manager(NonNull<ACameraManager>);

impl Manager {
    fn new() -> Result<Self, String> {
        // SAFETY: no preconditions; returns null on failure, which is handled below.
        NonNull::new(unsafe { ACameraManager_create() })
            .map(Manager)
            .ok_or_else(|| "ACameraManager_create failed".to_string())
    }

    fn camera_ids(&self) -> Result<Vec<CString>, String> {
        let mut list: *mut ACameraIdList = ptr::null_mut();
        // SAFETY: the manager is valid (owned by `self`); `list` is a valid out-pointer.
        cam(unsafe { ACameraManager_getCameraIdList(self.0.as_ptr(), &mut list) }, "getCameraIdList")?;
        if list.is_null() {
            return Err("getCameraIdList returned null".into());
        }
        // SAFETY: on success `list` points to a valid `ACameraIdList` whose `cameraIds` holds
        // `numCameras` valid NUL-terminated strings; both stay valid until
        // `ACameraManager_deleteCameraIdList` below. The strings are copied out first.
        let ids = unsafe {
            let l = &*list;
            (0..l.numCameras.max(0) as usize)
                .map(|i| CStr::from_ptr(*l.cameraIds.add(i)).to_owned())
                .collect()
        };
        // SAFETY: `list` came from `getCameraIdList` and is deleted exactly once; nothing
        // borrows from it anymore because `ids` owns copies.
        unsafe { ACameraManager_deleteCameraIdList(list) };
        Ok(ids)
    }

    fn characteristics(&self, id: &CStr) -> Result<Metadata, String> {
        let mut meta: *mut ACameraMetadata = ptr::null_mut();
        // SAFETY: manager valid; `id` is a valid NUL-terminated string for the call; `meta` is a
        // valid out-pointer.
        cam(
            unsafe { ACameraManager_getCameraCharacteristics(self.0.as_ptr(), id.as_ptr(), &mut meta) },
            "getCameraCharacteristics",
        )?;
        NonNull::new(meta).map(Metadata).ok_or_else(|| "null characteristics".to_string())
    }

    fn open(&self, id: &CStr, context: *mut c_void) -> Result<Device, String> {
        let mut callbacks = ACameraDevice_StateCallbacks {
            context,
            onDisconnected: Some(on_disconnected),
            onError: Some(on_error),
        };
        let mut device: *mut ACameraDevice = ptr::null_mut();
        // SAFETY: manager valid; `id` valid for the call; the NDK copies `callbacks` during the
        // call; `context` stays valid until `Camera` is dropped (see `shared_from`); `device` is a
        // valid out-pointer.
        cam(
            unsafe { ACameraManager_openCamera(self.0.as_ptr(), id.as_ptr(), &mut callbacks, &mut device) },
            "openCamera",
        )?;
        NonNull::new(device).map(Device).ok_or_else(|| "null camera device".to_string())
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        // SAFETY: valid pointer from `ACameraManager_create`, deleted exactly once.
        unsafe { ACameraManager_delete(self.0.as_ptr()) };
    }
}

struct Metadata(NonNull<ACameraMetadata>);

impl Metadata {
    /// Looks up an entry and requires its stored type to be `expected` (so the union field the
    /// callers read is the active one).
    fn entry(&self, tag: acamera_metadata_tag, expected: u32) -> Option<ACameraMetadata_const_entry> {
        // SAFETY: `ACameraMetadata_const_entry` is a plain C struct of integers and a union of
        // raw pointers; all-zero (null pointers, count 0) is a valid value.
        let mut e: ACameraMetadata_const_entry = unsafe { std::mem::zeroed() };
        // SAFETY: metadata valid (owned by `self`); `e` is a valid out-pointer.
        let status = unsafe { ACameraMetadata_getConstEntry(self.0.as_ptr(), tag.0, &mut e) };
        (status == camera_status_t::ACAMERA_OK && e.count > 0 && u32::from(e.type_) == expected).then_some(e)
    }

    fn i32s(&self, tag: acamera_metadata_tag) -> Option<Vec<i32>> {
        let e = self.entry(tag, TYPE_INT32)?;
        // SAFETY: the entry type is INT32, so `i32_` is the active union field; it points to
        // `count` ints owned by the metadata, which is borrowed by `self` for this whole call
        // (the data is copied into the Vec before returning).
        Some(unsafe { std::slice::from_raw_parts(e.data.i32_, e.count as usize) }.to_vec())
    }

    fn byte(&self, tag: acamera_metadata_tag) -> Option<u8> {
        let e = self.entry(tag, TYPE_BYTE)?;
        // SAFETY: the entry type is BYTE, so `u8_` is the active field; `entry` ensured
        // `count > 0`, so at least one byte is readable.
        Some(unsafe { *e.data.u8_ })
    }
}

impl Drop for Metadata {
    fn drop(&mut self) {
        // SAFETY: valid pointer from `getCameraCharacteristics`, freed exactly once.
        unsafe { ACameraMetadata_free(self.0.as_ptr()) };
    }
}

struct Device(NonNull<ACameraDevice>);

impl Device {
    fn create_preview_request(&self) -> Result<Request, String> {
        let mut req: *mut ACaptureRequest = ptr::null_mut();
        // SAFETY: device valid (owned by `self`); `req` is a valid out-pointer.
        cam(
            unsafe {
                ACameraDevice_createCaptureRequest(
                    self.0.as_ptr(),
                    ACameraDevice_request_template::TEMPLATE_PREVIEW,
                    &mut req,
                )
            },
            "createCaptureRequest",
        )?;
        NonNull::new(req).map(Request).ok_or_else(|| "null capture request".to_string())
    }

    fn create_session(&self, container: &OutputContainer) -> Result<Session, String> {
        let mut callbacks = ACameraCaptureSession_stateCallbacks {
            context: ptr::null_mut(),
            onClosed: Some(on_session_state),
            onReady: Some(on_session_state),
            onActive: Some(on_session_state),
        };
        let mut session: *mut ACameraCaptureSession = ptr::null_mut();
        // SAFETY: device and container valid; the NDK copies `callbacks` during the call (our
        // callbacks ignore their context anyway); `session` is a valid out-pointer.
        cam(
            unsafe {
                ACameraDevice_createCaptureSession(self.0.as_ptr(), container.0.as_ptr(), &mut callbacks, &mut session)
            },
            "createCaptureSession",
        )?;
        NonNull::new(session).map(Session).ok_or_else(|| "null capture session".to_string())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: valid device, closed exactly once. `Camera` drops the session first.
        unsafe { ACameraDevice_close(self.0.as_ptr()) };
    }
}

struct Request(NonNull<ACaptureRequest>);

impl Request {
    fn add_target(&self, target: &Target) -> Result<(), String> {
        // SAFETY: both pointers are valid and owned by live wrappers; the request keeps using the
        // target, which `Camera` keeps alive longer than the request.
        cam(unsafe { ACaptureRequest_addTarget(self.0.as_ptr(), target.0.as_ptr()) }, "addTarget")
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: valid request, freed exactly once.
        unsafe { ACaptureRequest_free(self.0.as_ptr()) };
    }
}

struct Target(NonNull<ACameraOutputTarget>);

impl Target {
    fn new(window: NonNull<ANativeWindow>) -> Result<Self, String> {
        let mut t: *mut ACameraOutputTarget = ptr::null_mut();
        // SAFETY: `window` is the reader's window, valid while the reader lives (it outlives this
        // target, see `Camera` field order); `t` is a valid out-pointer.
        cam(unsafe { ACameraOutputTarget_create(window.as_ptr(), &mut t) }, "OutputTarget_create")?;
        NonNull::new(t).map(Target).ok_or_else(|| "null output target".to_string())
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // SAFETY: valid target, freed exactly once.
        unsafe { ACameraOutputTarget_free(self.0.as_ptr()) };
    }
}

struct SessionOutput(NonNull<ACaptureSessionOutput>);

impl SessionOutput {
    fn new(window: NonNull<ANativeWindow>) -> Result<Self, String> {
        let mut o: *mut ACaptureSessionOutput = ptr::null_mut();
        // SAFETY: as for `Target::new`.
        cam(unsafe { ACaptureSessionOutput_create(window.as_ptr(), &mut o) }, "SessionOutput_create")?;
        NonNull::new(o).map(SessionOutput).ok_or_else(|| "null session output".to_string())
    }
}

impl Drop for SessionOutput {
    fn drop(&mut self) {
        // SAFETY: valid output, freed exactly once.
        unsafe { ACaptureSessionOutput_free(self.0.as_ptr()) };
    }
}

struct OutputContainer(NonNull<ACaptureSessionOutputContainer>);

impl OutputContainer {
    fn new() -> Result<Self, String> {
        let mut c: *mut ACaptureSessionOutputContainer = ptr::null_mut();
        // SAFETY: `c` is a valid out-pointer.
        cam(unsafe { ACaptureSessionOutputContainer_create(&mut c) }, "OutputContainer_create")?;
        NonNull::new(c).map(OutputContainer).ok_or_else(|| "null output container".to_string())
    }

    fn add(&self, output: &SessionOutput) -> Result<(), String> {
        // SAFETY: both pointers valid and owned by live wrappers.
        cam(unsafe { ACaptureSessionOutputContainer_add(self.0.as_ptr(), output.0.as_ptr()) }, "OutputContainer_add")
    }
}

impl Drop for OutputContainer {
    fn drop(&mut self) {
        // SAFETY: valid container, freed exactly once.
        unsafe { ACaptureSessionOutputContainer_free(self.0.as_ptr()) };
    }
}

struct Session(NonNull<ACameraCaptureSession>);

impl Session {
    fn start_repeating(&self, request: &Request) -> Result<(), String> {
        let mut req = request.0.as_ptr();
        // SAFETY: session valid; null `callbacks` and null sequence-id out-pointer are allowed;
        // `&mut req` is one valid request pointer, matching `numRequests == 1`.
        cam(
            unsafe {
                ACameraCaptureSession_setRepeatingRequest(self.0.as_ptr(), ptr::null_mut(), 1, &mut req, ptr::null_mut())
            },
            "setRepeatingRequest",
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: valid session; stopped and closed exactly once, before the device is closed
        // (field order in `Camera`).
        unsafe {
            ACameraCaptureSession_stopRepeating(self.0.as_ptr());
            ACameraCaptureSession_close(self.0.as_ptr());
        }
    }
}

struct Reader(NonNull<AImageReader>);

impl Reader {
    fn new(width: i32, height: i32) -> Result<Self, String> {
        let mut r: *mut AImageReader = ptr::null_mut();
        // SAFETY: `r` is a valid out-pointer; the arguments are plain integers validated by the NDK.
        media(unsafe { AImageReader_new(width, height, YUV_420_888, MAX_IMAGES, &mut r) }, "AImageReader_new")?;
        NonNull::new(r).map(Reader).ok_or_else(|| "null image reader".to_string())
    }

    fn set_listener(&self, context: *mut c_void) -> Result<(), String> {
        let mut listener = AImageReader_ImageListener { context, onImageAvailable: Some(on_image) };
        // SAFETY: reader valid; the NDK copies `listener` during the call; `context` stays valid
        // until the reader is deleted (see `shared_from`).
        media(unsafe { AImageReader_setImageListener(self.0.as_ptr(), &mut listener) }, "setImageListener")
    }

    /// The reader's output surface; valid for as long as `self` is alive.
    fn window(&self) -> Result<NonNull<ANativeWindow>, String> {
        let mut w: *mut ANativeWindow = ptr::null_mut();
        // SAFETY: reader valid; `w` is a valid out-pointer. The window is owned by the reader,
        // so it is NOT released here.
        media(unsafe { AImageReader_getWindow(self.0.as_ptr(), &mut w) }, "getWindow")?;
        NonNull::new(w).ok_or_else(|| "null reader window".to_string())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: valid reader, deleted exactly once. Deleting stops its image callbacks.
        unsafe { AImageReader_delete(self.0.as_ptr()) };
    }
}

// ─────────────────────────────────────── public API ───────────────────────────────────────

pub struct Camera {
    // Field order == drop order == required NDK teardown order:
    // session first, then everything it uses, then the device, then the reader that owns the
    // surface, the manager, and finally the callback context.
    _session: Session,
    _request: Request,
    _target: Target,
    _output: SessionOutput,
    _container: OutputContainer,
    _device: Device,
    _reader: Reader,
    _manager: Manager,
    shared: Arc<Shared>,
    _ctx: SharedCtx,
}

impl Camera {
    /// Opens the back camera (or the first one) and starts streaming.
    /// The CAMERA permission must already be granted.
    pub fn start(on_frame: impl Fn(Arc<Frame>) + Send + Sync + 'static) -> Result<Camera, String> {
        let shared = Arc::new(Shared {
            latest: Mutex::new(None),
            seq: AtomicU64::new(0),
            on_frame: Box::new(on_frame),
            rotation: AtomicI32::new(0),
            alive: AtomicBool::new(true),
        });
        // Locals drop in reverse declaration order, so on an early `?` return everything created
        // so far is released in the right order and `ctx` goes last.
        let ctx = SharedCtx::new(&shared);
        let manager = Manager::new()?;

        let (id, meta) = pick_camera(&manager)?;
        let rotation = meta.i32s(acamera_metadata_tag::ACAMERA_SENSOR_ORIENTATION).and_then(|v| v.first().copied()).unwrap_or(0);
        let (w, h) = pick_size(&meta);
        drop(meta);
        log::info!("camera {id:?}: {w}x{h}, sensor rotation {rotation}");
        shared.rotation.store(rotation, Ordering::Relaxed);

        let reader = Reader::new(w, h)?;
        reader.set_listener(ctx.as_context())?;
        let window = reader.window()?;
        let device = manager.open(&id, ctx.as_context())?;

        let request = device.create_preview_request()?;
        let target = Target::new(window)?;
        request.add_target(&target)?;
        let container = OutputContainer::new()?;
        let output = SessionOutput::new(window)?;
        container.add(&output)?;
        let session = device.create_session(&container)?;
        session.start_repeating(&request)?;

        Ok(Camera {
            _session: session,
            _request: request,
            _target: target,
            _output: output,
            _container: container,
            _device: device,
            _reader: reader,
            _manager: manager,
            shared,
            _ctx: ctx,
        })
    }

    /// The newest frame (shared, not consumed).
    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.shared.latest.lock().unwrap().clone()
    }

    /// `false` once the system disconnected the camera (e.g. the app was sent to the background).
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }
}

/// Prefers the back-facing camera, else the first one that reports characteristics.
fn pick_camera(manager: &Manager) -> Result<(CString, Metadata), String> {
    let mut first: Option<(CString, Metadata)> = None;
    for id in manager.camera_ids()? {
        let Ok(meta) = manager.characteristics(&id) else { continue };
        let back = meta.byte(acamera_metadata_tag::ACAMERA_LENS_FACING)
            == Some(acamera_metadata_enum_acamera_lens_facing::ACAMERA_LENS_FACING_BACK.0 as u8);
        if back {
            return Ok((id, meta));
        }
        first.get_or_insert((id, meta));
    }
    first.ok_or_else(|| "no camera found".to_string())
}

/// Picks the YUV_420_888 output size: width in 640..=1280, preferring 4:3 or 16:9 (natural
/// preview shapes; some phones also offer a 1:1 crop that wastes the field of view) and then
/// the largest area. Falls back to the largest size of any shape, then to 640x480.
fn pick_size(meta: &Metadata) -> (i32, i32) {
    let Some(cfg) = meta.i32s(acamera_metadata_tag::ACAMERA_SCALER_AVAILABLE_STREAM_CONFIGURATIONS) else {
        return (640, 480);
    };
    let sizes: Vec<(i32, i32)> = cfg
        .chunks_exact(4)
        // (format, width, height, isInput); isInput == 0 means an output configuration
        .filter(|c| c[0] == YUV_420_888 && c[3] == 0 && (640..=MAX_WIDTH).contains(&c[1]))
        .map(|c| (c[1], c[2]))
        .collect();
    let natural = |&(w, h): &(i32, i32)| w * 3 == h * 4 || w * 4 == h * 3 || w * 9 == h * 16 || w * 16 == h * 9;
    let area = |&(w, h): &(i32, i32)| w * h;
    sizes
        .iter()
        .copied()
        .filter(natural)
        .max_by_key(area)
        .or_else(|| sizes.iter().copied().max_by_key(area))
        .unwrap_or((640, 480))
}
