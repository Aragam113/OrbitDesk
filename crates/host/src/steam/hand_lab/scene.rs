//! A scene must actually present in order to become interactive. Use one
//! small, dark D3D11 texture for both eyes. No screen or headset capture.
use super::*;

#[link(name = "d3d11")]
unsafe extern "system" {
    fn D3D11CreateDevice(
        adapter: *mut c_void,
        driver: u32,
        software: *mut c_void,
        flags: u32,
        levels: *const i32,
        count: u32,
        sdk: u32,
        device: *mut *mut c_void,
        selected: *mut i32,
        immediate: *mut *mut c_void,
    ) -> i32;
}
#[repr(C)]
struct Texture {
    handle: *mut c_void,
    kind: i32,
    space: i32,
}
#[repr(C)]
struct Initial {
    data: *const u32,
    pitch: u32,
    slice: u32,
}
type NewImage = unsafe extern "system" fn(
    *mut c_void,
    *const [u32; 11],
    *const Initial,
    *mut *mut c_void,
) -> i32;
type Release = unsafe extern "system" fn(*mut c_void) -> u32;
type Wait = unsafe extern "system" fn(*mut [u64; 10], u32, *mut [u64; 10], u32) -> i32;
type Submit = unsafe extern "system" fn(i32, *const Texture, *const [f32; 4], u32) -> i32;
type Present = unsafe extern "system" fn();

struct Object(*mut c_void);
impl Object {
    fn table(&self) -> Table {
        unsafe { *self.0.cast::<Table>() }
    }
}
impl Drop for Object {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                method!(self.table(), 2, Release)(self.0);
            }
        }
    }
}
pub(super) struct Surface {
    image: Object,
    _device: Object,
    compositor: Table,
}
impl Surface {
    pub(super) fn new(compositor: Table) -> Result<Self> {
        use std::ptr::{null, null_mut};
        // Standard ID3D11Device::CreateTexture2D and IUnknown::Release.
        unsafe {
            let mut device = Object(null_mut());
            let hr = D3D11CreateDevice(
                null_mut(),
                1,
                null_mut(),
                0,
                null(),
                0,
                7,
                &mut device.0,
                null_mut(),
                null_mut(),
            );
            ensure!(hr >= 0 && !device.0.is_null(), "D3D11 device {hr}");
            let mut image = Object(null_mut());
            let pixels = vec![0xff211409u32; 256 * 256];
            let init = Initial {
                data: pixels.as_ptr(),
                pitch: 256 * 4,
                slice: 0,
            };
            let desc = [256u32, 256, 1, 1, 28, 1, 0, 0, 8 | 32, 0, 0];
            let hr = method!(device.table(), 5, NewImage)(device.0, &desc, &init, &mut image.0);
            ensure!(hr >= 0 && !image.0.is_null(), "D3D11 texture {hr}");
            Ok(Self {
                image,
                _device: device,
                compositor,
            })
        }
    }
    pub(super) fn present(&self) -> Result<()> {
        let v = self.compositor;
        let mut pose = [0_u64; 10];
        let texture = Texture {
            handle: self.image.0,
            kind: 0,
            space: 1,
        };
        // IVRCompositor_029 Win64 slots verified by Check-OpenVR.ps1.
        unsafe {
            let status = method!(v, 2, Wait)(&mut pose, 1, std::ptr::null_mut(), 0);
            if status == 101 {
                return Ok(());
            }
            ok(status, "WaitGetPoses")?;
            for eye in [0, 1] {
                let status = method!(v, 6, Submit)(eye, &texture, std::ptr::null(), 0);
                if status == 101 {
                    return Ok(());
                }
                ok(status, "Submit")?;
            }
            method!(v, 9, Present)();
        }
        Ok(())
    }
}
