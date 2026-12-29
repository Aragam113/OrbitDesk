//! JNI is scoped to the companion process. No VM references or OS consent
//! tokens cross into the Rust runtime.
use crate::sender::{Session, listen};
use jni::{
    JNIEnv,
    objects::{JByteArray, JClass, JString},
    sys::{jboolean, jint, jlong, jstring},
};
use orbit_wire::cast::{Format, Kind, Packet};
use orbit_wire::language::Language;
use parking_lot::Mutex;
use std::{
    net::Ipv4Addr,
    sync::{Arc, LazyLock},
};
use tokio::runtime::{Builder, Runtime};

static STATE: LazyLock<Arc<Mutex<Session>>> = LazyLock::new(Arc::default);
static RUNTIME: LazyLock<Option<Runtime>> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("cast")
        .enable_all()
        .build()
        .ok()
});

fn read(env: &mut JNIEnv<'_>, value: JString<'_>) -> Option<String> {
    env.get_string(&value).ok().map(|s| s.into())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_language(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    dir: JString<'_>,
    selection: jint,
) -> jint {
    let Some(path) = read(&mut env, dir) else {
        return -1;
    };
    let dir = std::path::Path::new(&path);
    let language = match selection {
        -1 => Language::load(dir),
        0 => Language::English,
        1 => Language::Russian,
        _ => return -1,
    };
    if selection >= 0 && language.save(dir).is_err() {
        return -1;
    }
    language.activate();
    jint::from(language == Language::Russian)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_listen(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    addr: JString<'_>,
    prefix: jint,
) -> jlong {
    let Some(runtime) = RUNTIME.as_ref() else {
        return 0;
    };
    let Some(ip) = read(&mut env, addr).and_then(|s| s.parse::<Ipv4Addr>().ok()) else {
        return 0;
    };
    let _guard = runtime.enter();
    listen(STATE.clone(), ip, prefix as u32).unwrap_or_default()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_status(
    env: JNIEnv<'_>,
    _: JClass<'_>,
) -> jstring {
    env.new_string(STATE.lock().status())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_approve(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    code: JString<'_>,
) -> jboolean {
    read(&mut env, code)
        .is_some_and(|s| STATE.lock().approved(id, &s))
        .into()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_begin(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    w: jint,
    h: jint,
    fps: jint,
    sound: jboolean,
    receive: jboolean,
    mic: jboolean,
) -> jboolean {
    let (Ok(width), Ok(height), Ok(fps)) = (u16::try_from(w), u16::try_from(h), u8::try_from(fps))
    else {
        return 0;
    };
    STATE
        .lock()
        .begin(
            id,
            Format {
                width,
                height,
                fps,
                audio: sound != 0,
                pc_sound: receive != 0,
                mic: mic != 0,
            },
        )
        .into()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_voice(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    status: jint,
    array: JByteArray<'_>,
) -> jboolean {
    use orbit_wire::voice::{PCM, State};
    let Some(tag) = u8::try_from(status).ok().and_then(State::from_code) else {
        return 0;
    };
    if tag != State::Speech {
        return STATE.lock().send_voice(id, tag, &[]).into();
    }
    if array.is_null() || env.get_array_length(&array).ok() != Some(PCM as i32) {
        return 0;
    }
    let mut buffer = [0u8; PCM];
    // JNI jbyte and u8 have identical layouts. JNI copies into a stack buffer.
    let samples = unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<i8>(), PCM) };
    if env.get_byte_array_region(&array, 0, samples).is_err() {
        return 0;
    }
    STATE.lock().send_voice(id, tag, &buffer).into()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_output(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    status: jint,
) {
    if let Ok(tag) = u8::try_from(status) {
        STATE.lock().note(id, tag);
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_pull(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    array: JByteArray<'_>,
) -> jint {
    let mut buffer = [0u8; orbit_wire::monitor::PCM];
    let size = STATE.lock().render(id, &mut buffer);
    if size > 0 {
        // jbyte and u8 have equal layout. The JVM copies this slice synchronously.
        let samples =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<i8>(), buffer.len()) };
        if env.set_byte_array_region(&array, 0, samples).is_err() {
            return -1;
        }
    }
    size
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_live(
    _: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
) -> jboolean {
    STATE.lock().live(id).into()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_end(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    reason: JString<'_>,
) {
    let message = read(&mut env, reason).unwrap_or_default();
    STATE.lock().end(id, message)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_local_orbitdesk_cast_Bridge_packet(
    env: JNIEnv<'_>,
    _: JClass<'_>,
    id: jlong,
    audio: jboolean,
    key: jboolean,
    pts: jlong,
    array: JByteArray<'_>,
    size: jint,
) -> jint {
    let kind = if audio != 0 { Kind::Audio } else { Kind::Video };
    if pts < 0 || kind.check(size as usize).is_err() || !STATE.lock().live(id) {
        return 0;
    }
    let mut data = vec![0u8; size as usize];
    // JNI jbyte is signed, but it has the same size, alignment and bit
    // patterns as u8. This borrow ends before the packet is queued.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<i8>(), data.len()) };
    if env.get_byte_array_region(&array, 0, bytes).is_err() {
        return 0;
    }
    STATE.lock().push(
        id,
        kind,
        key != 0,
        Packet {
            pts: pts as u64,
            data,
        },
    )
}
