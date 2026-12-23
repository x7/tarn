use std::ffi::{CStr, c_char, c_void};
use std::ptr;

type Handle = *mut c_void;

const DEVICES: usize = 8;
const PLATFORM_DEVICE: u32 = 0x313f;
const EXTENSIONS: i32 = 0x3055;
const GLES: u32 = 0x30a0;
const RENDERABLE: [i32; 5] = [0x3033, 1, 0x3040, 0x40, 0x3038];
const CONTEXT: [i32; 9] = [0x3098, 3, 0x30fb, 0, 0x30bf, 1, 0x3138, 0x31bf, 0x3038];

struct Calls {
    proc_address: unsafe extern "C" fn(*const c_char) -> Handle,
    initialize: unsafe extern "C" fn(Handle, *mut i32, *mut i32) -> u32,
    bind_api: unsafe extern "C" fn(u32) -> u32,
    choose_config: unsafe extern "C" fn(Handle, *const i32, *mut Handle, i32, *mut i32) -> u32,
    create_context: unsafe extern "C" fn(Handle, Handle, Handle, *const i32) -> Handle,
    error: unsafe extern "C" fn() -> u32,
    destroy_context: unsafe extern "C" fn(Handle, Handle) -> u32,
    make_current: unsafe extern "C" fn(Handle, Handle, Handle, Handle) -> u32,
    query_devices: unsafe extern "C" fn(i32, *mut Handle, *mut i32) -> u32,
    device_text: unsafe extern "C" fn(Handle, i32) -> *const c_char,
    platform_display: unsafe extern "C" fn(u32, Handle, *const i32) -> Handle,
}

pub struct Egl {
    calls: Calls,
    display: Handle,
    config: Handle,
    pub is_hardware: bool,
}

pub struct GlContext(Handle);

unsafe fn load() -> Option<Calls> {
    unsafe {
        let library = libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if library.is_null() {
            return None;
        }

        let own = |name: &CStr| Some(libc::dlsym(library, name.as_ptr())).filter(|found| !found.is_null());
        let proc_address: unsafe extern "C" fn(*const c_char) -> Handle = std::mem::transmute(own(c"eglGetProcAddress")?);
        let extra = |name: &CStr| Some(proc_address(name.as_ptr())).filter(|found| !found.is_null());

        Some(Calls {
            proc_address,
            initialize: std::mem::transmute::<Handle, _>(own(c"eglInitialize")?),
            bind_api: std::mem::transmute::<Handle, _>(own(c"eglBindAPI")?),
            choose_config: std::mem::transmute::<Handle, _>(own(c"eglChooseConfig")?),
            create_context: std::mem::transmute::<Handle, _>(own(c"eglCreateContext")?),
            error: std::mem::transmute::<Handle, _>(own(c"eglGetError")?),
            destroy_context: std::mem::transmute::<Handle, _>(own(c"eglDestroyContext")?),
            make_current: std::mem::transmute::<Handle, _>(own(c"eglMakeCurrent")?),
            query_devices: std::mem::transmute::<Handle, _>(extra(c"eglQueryDevicesEXT")?),
            device_text: std::mem::transmute::<Handle, _>(extra(c"eglQueryDeviceStringEXT")?),
            platform_display: std::mem::transmute::<Handle, _>(extra(c"eglGetPlatformDisplayEXT")?),
        })
    }
}

impl Calls {
    unsafe fn is_software(&self, device: Handle) -> bool {
        let text = unsafe { (self.device_text)(device, EXTENSIONS) };

        !text.is_null() && unsafe { CStr::from_ptr(text) }.to_string_lossy().contains("software")
    }

    unsafe fn open(&self, device: Handle) -> Option<(Handle, Handle)> {
        unsafe {
            let display = (self.platform_display)(PLATFORM_DEVICE, device, ptr::null());
            if display.is_null() || (self.initialize)(display, ptr::null_mut(), ptr::null_mut()) == 0 {
                return None;
            }

            let (mut config, mut count) = (ptr::null_mut(), 0);
            let is_ready = (self.bind_api)(GLES) != 0
                && (self.choose_config)(display, RENDERABLE.as_ptr(), &mut config, 1, &mut count) != 0
                && count > 0;

            is_ready.then_some((display, config))
        }
    }
}

impl Egl {
    pub fn open(only_software: bool) -> Option<Egl> {
        let calls = unsafe { load() }?;
        let mut devices = [ptr::null_mut(); DEVICES];
        let mut count = 0;
        unsafe { (calls.query_devices)(DEVICES as i32, devices.as_mut_ptr(), &mut count) };
        let mut known: Vec<_> = devices[..count.clamp(0, DEVICES as i32) as usize]
            .iter()
            .map(|device| (unsafe { calls.is_software(*device) }, *device))
            .filter(|(is_software, _)| *is_software || !only_software)
            .collect();
        known.sort_by_key(|(is_software, _)| *is_software);
        let (is_software, (display, config)) =
            known.into_iter().find_map(|(is_software, device)| Some((is_software, unsafe { calls.open(device) }?)))?;

        Some(Egl { calls, display, config, is_hardware: !is_software })
    }

    pub fn context(&self) -> Option<GlContext> {
        let made = unsafe { (self.calls.create_context)(self.display, self.config, ptr::null_mut(), CONTEXT.as_ptr()) };

        (!made.is_null()).then_some(GlContext(made))
    }

    pub fn enter(&self, context: &GlContext) -> bool {
        unsafe { (self.calls.make_current)(self.display, ptr::null_mut(), ptr::null_mut(), context.0) != 0 }
    }

    pub fn error(&self) -> u32 {
        unsafe { (self.calls.error)() }
    }

    pub fn close(&self, context: GlContext) {
        unsafe {
            (self.calls.make_current)(self.display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            (self.calls.destroy_context)(self.display, context.0);
        }
    }

    pub fn find(&self, name: &str) -> Handle {
        let name = std::ffi::CString::new(name).unwrap_or_default();

        unsafe { (self.calls.proc_address)(name.as_ptr()) }
    }
}
