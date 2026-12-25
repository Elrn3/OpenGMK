//! EGL / OpenGL ES 3 context for Android (IWannaOpen addition).
//!
//! The Android app owns the window (a `SurfaceView`); ramen's Android backend tells us which `ANativeWindow` to draw
//! into. That surface can disappear at any time (for example when the app goes to the background) and come back
//! later as a different window. The GL context and everything in it survive this: only the EGL window surface is
//! recreated. While there is no surface, or while the app is paused, `swap_buffers` waits, which pauses the game.

use ramen::{
    connection::Connection,
    platform::android::{self, SurfaceState},
    window::Window,
};
use std::{
    cell::Cell,
    ffi::c_void,
    os::raw::c_char,
    ptr::{self, null_mut},
};

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLContext = *mut c_void;
type EGLSurface = *mut c_void;
type EGLint = i32;
type EGLBoolean = u32;

const EGL_NONE: EGLint = 0x3038;
const EGL_ALPHA_SIZE: EGLint = 0x3021;
const EGL_BLUE_SIZE: EGLint = 0x3022;
const EGL_GREEN_SIZE: EGLint = 0x3023;
const EGL_RED_SIZE: EGLint = 0x3024;
const EGL_DEPTH_SIZE: EGLint = 0x3025;
const EGL_STENCIL_SIZE: EGLint = 0x3026;
const EGL_NATIVE_VISUAL_ID: EGLint = 0x302E;
const EGL_SAMPLES: EGLint = 0x3031;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;
const EGL_WINDOW_BIT: EGLint = 0x0004;
const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;

#[link(name = "EGL")]
extern "C" {
    fn eglGetDisplay(display_id: *mut c_void) -> EGLDisplay;
    fn eglInitialize(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    fn eglChooseConfig(
        dpy: EGLDisplay,
        attrib_list: *const EGLint,
        configs: *mut EGLConfig,
        config_size: EGLint,
        num_config: *mut EGLint,
    ) -> EGLBoolean;
    fn eglGetConfigAttrib(dpy: EGLDisplay, config: EGLConfig, attribute: EGLint, value: *mut EGLint) -> EGLBoolean;
    fn eglCreateContext(
        dpy: EGLDisplay,
        config: EGLConfig,
        share_context: EGLContext,
        attrib_list: *const EGLint,
    ) -> EGLContext;
    fn eglCreateWindowSurface(
        dpy: EGLDisplay,
        config: EGLConfig,
        win: *mut c_void,
        attrib_list: *const EGLint,
    ) -> EGLSurface;
    fn eglMakeCurrent(dpy: EGLDisplay, draw: EGLSurface, read: EGLSurface, ctx: EGLContext) -> EGLBoolean;
    fn eglSwapBuffers(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglSwapInterval(dpy: EGLDisplay, interval: EGLint) -> EGLBoolean;
    fn eglDestroySurface(dpy: EGLDisplay, surface: EGLSurface) -> EGLBoolean;
    fn eglDestroyContext(dpy: EGLDisplay, ctx: EGLContext) -> EGLBoolean;
    fn eglTerminate(dpy: EGLDisplay) -> EGLBoolean;
    fn eglGetError() -> EGLint;
    fn eglGetProcAddress(procname: *const c_char) -> *mut c_void;
}

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_acquire(window: *mut c_void);
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_setBuffersGeometry(window: *mut c_void, width: i32, height: i32, format: i32) -> i32;
}

pub struct PlatformImpl {
    display: EGLDisplay,
    config: EGLConfig,
    context: EGLContext,
    surface: EGLSurface,
    /// The window `surface` draws into. We hold our own reference to it.
    window: *mut c_void,
    /// The surface generation (see ramen's Android backend) that `surface` belongs to.
    generation: u64,
    swap_interval: Cell<u32>,
}

impl PlatformImpl {
    pub unsafe fn new(_connection: &Connection, _window: &Window) -> Result<Self, String> {
        let display = eglGetDisplay(null_mut());
        if display.is_null() {
            return Err("EGL: no display".into())
        }
        let (mut major, mut minor) = (0, 0);
        if eglInitialize(display, &mut major, &mut minor) == 0 {
            return Err(format!("EGL: eglInitialize failed (error 0x{:x})", eglGetError()))
        }
        let config = choose_config(display)?;
        let context_attribs = [EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE];
        let context = eglCreateContext(display, config, null_mut(), context_attribs.as_ptr());
        if context.is_null() {
            return Err(format!("EGL: could not create an OpenGL ES 3 context (error 0x{:x})", eglGetError()))
        }
        eprintln!("EGL {}.{} initialised", major, minor);

        let mut imp = PlatformImpl {
            display,
            config,
            context,
            surface: null_mut(),
            window: null_mut(),
            generation: 0,
            swap_interval: Cell::new(1),
        };

        // Wait for the app to give us a surface, then draw into it
        let mut state = android::surface();
        android::set_renderer_attached(&mut state, true);
        while state.window.is_null() {
            state = android::wait_surface_change(state, None);
        }
        imp.switch_surface(&mut state);
        drop(state);
        if imp.surface.is_null() {
            return Err(format!("EGL: could not create a window surface (error 0x{:x})", eglGetError()))
        }
        Ok(imp)
    }

    /// Lets go of the current surface (if any) and switches to the window in `state` (if any).
    unsafe fn switch_surface(&mut self, state: &mut SurfaceState) {
        if !self.surface.is_null() {
            eglMakeCurrent(self.display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            eglDestroySurface(self.display, self.surface);
            self.surface = null_mut();
        }
        if !self.window.is_null() {
            ANativeWindow_release(self.window);
            self.window = null_mut();
        }
        self.generation = state.generation;
        let window = state.window;
        if !window.is_null() {
            ANativeWindow_acquire(window);
            let mut format = 0;
            eglGetConfigAttrib(self.display, self.config, EGL_NATIVE_VISUAL_ID, &mut format);
            ANativeWindow_setBuffersGeometry(window, 0, 0, format);
            let surface = eglCreateWindowSurface(self.display, self.config, window, ptr::null());
            if surface.is_null() {
                eprintln!("EGL: eglCreateWindowSurface failed (error 0x{:x})", eglGetError());
                ANativeWindow_release(window);
            } else if eglMakeCurrent(self.display, surface, surface, self.context) == 0 {
                eprintln!("EGL: eglMakeCurrent failed (error 0x{:x})", eglGetError());
                eglDestroySurface(self.display, surface);
                ANativeWindow_release(window);
            } else {
                self.surface = surface;
                self.window = window;
                eglSwapInterval(self.display, self.swap_interval.get() as EGLint);
            }
        }
        eprintln!(
            "EGL: surface generation {} -> {}",
            self.generation,
            if self.surface.is_null() { "none" } else { "ready" }
        );
        let generation = state.generation;
        android::renderer_switched(state, generation);
    }

    pub unsafe fn get_function_loader() -> Result<Box<dyn FnMut(&'static str) -> *const c_void>, String> {
        // Core OpenGL ES functions are exported by libGLESv3.so; eglGetProcAddress covers the rest
        let lib = libc::dlopen(b"libGLESv3.so\0".as_ptr().cast(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        let mut name_buf: Vec<u8> = Vec::with_capacity(64);
        Ok(Box::new(move |name: &'static str| {
            name_buf.clear();
            name_buf.extend_from_slice(name.as_bytes());
            name_buf.push(0);
            let mut p = if lib.is_null() { null_mut() } else { libc::dlsym(lib, name_buf.as_ptr().cast()) };
            if p.is_null() {
                p = eglGetProcAddress(name_buf.as_ptr().cast());
            }
            p as *const c_void
        }))
    }

    pub unsafe fn clean_function_loader() {}

    /// Shows the frame and returns true. Blocks while the app is in the background or has no surface. If the player
    /// zooms while the game is paused (see zoom.rs), returns false without showing anything: the frame is then drawn
    /// again in its new place and shown with `show_paused`, and drawn once more before this is called again.
    pub unsafe fn swap_buffers(&mut self) -> bool {
        let mut state = android::surface();
        let mut waited = false;
        loop {
            if state.generation != self.generation {
                self.switch_surface(&mut state);
            }
            if state.paused || self.surface.is_null() {
                if !self.surface.is_null() && crate::zoom::take_redraw() {
                    return false
                }
                state = android::wait_surface_change(state, None);
                waited = true;
                continue
            }
            break
        }
        drop(state);
        if waited {
            crate::report::waited();
        }
        self.show_paused();
        true
    }

    /// Shows what was drawn, even while the game is paused (see `swap_buffers`)
    pub unsafe fn show_paused(&mut self) {
        // This can fail if the surface was destroyed just now; the next frame switches to the new one.
        if eglSwapBuffers(self.display, self.surface) == 0 {
            use std::sync::atomic::{AtomicU32, Ordering};
            static FAILURES: AtomicU32 = AtomicU32::new(0);
            let error = eglGetError();
            if FAILURES.fetch_add(1, Ordering::Relaxed) < 5 {
                eprintln!("EGL: eglSwapBuffers failed (error 0x{:x})", error);
            }
        }
    }

    pub unsafe fn set_swap_interval(&self, n: u32) -> bool {
        self.swap_interval.set(n);
        !self.surface.is_null() && eglSwapInterval(self.display, n as EGLint) != 0
    }

    pub unsafe fn get_swap_interval(&self) -> u32 {
        self.swap_interval.get()
    }

    pub unsafe fn wait_vsync(&self) {
        // Not available on Android; presenting with a swap interval of 1 already waits for vsync.
    }
}

impl Drop for PlatformImpl {
    fn drop(&mut self) {
        unsafe {
            eglMakeCurrent(self.display, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            if !self.surface.is_null() {
                eglDestroySurface(self.display, self.surface);
            }
            if !self.window.is_null() {
                ANativeWindow_release(self.window);
            }
            eglDestroyContext(self.display, self.context);
            eglTerminate(self.display);
            let mut state = android::surface();
            android::set_renderer_attached(&mut state, false);
        }
    }
}

/// Picks an RGB888 window config for OpenGL ES 3, preferring one without alpha, depth, stencil or multisampling:
/// the game is drawn into its own framebuffers and only copied to the window at the end.
unsafe fn choose_config(display: EGLDisplay) -> Result<EGLConfig, String> {
    let attribs = [
        EGL_RENDERABLE_TYPE,
        EGL_OPENGL_ES3_BIT,
        EGL_SURFACE_TYPE,
        EGL_WINDOW_BIT,
        EGL_RED_SIZE,
        8,
        EGL_GREEN_SIZE,
        8,
        EGL_BLUE_SIZE,
        8,
        EGL_NONE,
    ];
    let mut configs = [null_mut(); 64];
    let mut count = 0;
    if eglChooseConfig(display, attribs.as_ptr(), configs.as_mut_ptr(), configs.len() as EGLint, &mut count) == 0
        || count <= 0
    {
        return Err(format!("EGL: no OpenGL ES 3 config found (error 0x{:x})", eglGetError()))
    }
    let configs = &configs[..count as usize];
    let attrib = |config: EGLConfig, name: EGLint| {
        let mut value = 0;
        eglGetConfigAttrib(display, config, name, &mut value);
        value
    };
    let exact_rgb = |c: EGLConfig| attrib(c, EGL_RED_SIZE) == 8 && attrib(c, EGL_GREEN_SIZE) == 8 && attrib(c, EGL_BLUE_SIZE) == 8;
    let best = configs.iter().copied().find(|&c| {
        exact_rgb(c)
            && attrib(c, EGL_ALPHA_SIZE) == 0
            && attrib(c, EGL_DEPTH_SIZE) == 0
            && attrib(c, EGL_STENCIL_SIZE) == 0
            && attrib(c, EGL_SAMPLES) == 0
    });
    let good = || configs.iter().copied().find(|&c| exact_rgb(c) && attrib(c, EGL_ALPHA_SIZE) == 0);
    Ok(best.or_else(good).unwrap_or(configs[0]))
}
