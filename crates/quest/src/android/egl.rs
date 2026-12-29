use anyhow::{Context, Result, ensure};
use glow::HasContext;
use khronos_egl as egl;
use orbit_wire::language::tr;
use std::sync::Arc;
#[link(name = "EGL")]
unsafe extern "C" {}

pub struct Display {
    api: egl::Instance<egl::Static>,
    display: egl::Display,
    surface: egl::Surface,
    config: egl::Config,
    context: egl::Context,
    pub gl: Arc<glow::Context>,
}
impl Display {
    pub fn new() -> Result<Self> {
        let api = egl::Instance::new(egl::Static);
        let display = unsafe { api.get_display(egl::DEFAULT_DISPLAY) }.context("eglGetDisplay")?;
        api.initialize(display)?;
        api.bind_api(egl::OPENGL_ES_API)?;
        let config = api
            .choose_first_config(
                display,
                &[
                    egl::RED_SIZE,
                    8,
                    egl::GREEN_SIZE,
                    8,
                    egl::BLUE_SIZE,
                    8,
                    egl::ALPHA_SIZE,
                    8,
                    egl::DEPTH_SIZE,
                    0,
                    egl::STENCIL_SIZE,
                    0,
                    egl::SAMPLES,
                    0,
                    egl::SURFACE_TYPE,
                    egl::PBUFFER_BIT | egl::WINDOW_BIT,
                    egl::RENDERABLE_TYPE,
                    egl::OPENGL_ES3_BIT,
                    egl::NONE,
                ],
            )?
            .context(tr("EGL ES3 unavailable", "Нет EGL ES3"))?;
        let context = api.create_context(
            display,
            config,
            None,
            &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
        )?;
        let surface = api.create_pbuffer_surface(
            display,
            config,
            &[egl::WIDTH, 8, egl::HEIGHT, 8, egl::NONE],
        )?;
        api.make_current(display, Some(surface), Some(surface), Some(context))?;
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                api.get_proc_address(name)
                    .map_or(std::ptr::null(), |p| p as *const _)
            })
        };
        ensure!(
            gl.supported_extensions()
                .contains("GL_OES_EGL_image_external_essl3"),
            "GLES external texture support missing"
        );
        log::info!("GL {}", unsafe { gl.get_parameter_string(glow::VERSION) });
        Ok(Self {
            api,
            display,
            surface,
            config,
            context,
            gl: Arc::new(gl),
        })
    }
    pub fn binding(&self) -> openxr::opengles::SessionCreateInfo {
        openxr::opengles::SessionCreateInfo::Android {
            display: self.display.as_ptr(),
            config: self.config.as_ptr(),
            context: self.context.as_ptr(),
        }
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.api.make_current(self.display, None, None, None);
        let _ = self.api.destroy_surface(self.display, self.surface);
        let _ = self.api.destroy_context(self.display, self.context);
        let _ = self.api.terminate(self.display);
    }
}
