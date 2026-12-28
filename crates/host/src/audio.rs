//! Desktop and SteamVR use the same render-only, process-excluding WASAPI
//! source as Quest Cast. Each mode retains its original packet protocol.
use anyhow::{Result, anyhow};
use orbit_cast::output::{Route, Tap};
use orbit_wire::{AUDIO_SAMPLES, media};
use quinn::Connection;
use tokio::sync::watch;

pub async fn stream(c: Connection, mut paused: watch::Receiver<bool>) -> Result<()> {
    let mut seq = 0u32;
    loop {
        if *paused.borrow_and_update() {
            tokio::select! {
                _=c.closed()=>return Ok(()),
                changed=paused.changed()=>changed?,
            }
            continue;
        }
        let mut tap = Tap::subscribe(c.remote_address().ip(), Route::Desktop);
        loop {
            tokio::select! {
                biased;
                _=c.closed()=>return Ok(()),
                changed=paused.changed()=>{changed?;break}
                packet=tap.next_block()=>{
                    let pcm=packet.map_err(|hr|anyhow!("WASAPI 0x{hr:08x}"))?;
                    let samples:[i16;AUDIO_SAMPLES]=std::array::from_fn(|i|i16::from_le_bytes([pcm[i*2],pcm[i*2+1]]));
                    c.send_datagram(media::sound(seq,&samples))?;
                    seq=seq.wrapping_add(1);
                }
            }
        }
    }
}
