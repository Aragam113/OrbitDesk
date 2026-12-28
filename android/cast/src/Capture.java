package local.orbitdesk.cast;

import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioPlaybackCaptureConfiguration;
import android.media.AudioRecord;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.media.projection.MediaProjection;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.Surface;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;

/** A single-use projection. MediaCodec consumes the compositor Surface directly. */
final class Capture implements AutoCloseable {
    private static final int MAX_PICTURE=3*1024*1024;
    private static final String AVC=MediaFormat.MIMETYPE_VIDEO_AVC;
    private final long id;
    private final int density;
    private final MediaProjection projection;
    private int width, height, fps;
    private MediaCodec encoder;
    private VirtualDisplay display;
    private Surface surface;
    private AudioRecord playback;
    private Thread audioWorker;
    private PcSound pc;
    private Voice mic;
    private volatile boolean closed;
    private byte[] headers=new byte[0];
    private long lastSync=-1000;
    private boolean wasLive;

    Capture(long id, int density, MediaProjection token){
        this.id=id;this.density=density;this.projection=token;
    }

    private void configure(int preset) throws IOException {
        width=preset==0?1280:1920;
        height=preset==0?720:1080;
        fps=preset==2?60:30;
        MediaFormat format=MediaFormat.createVideoFormat(AVC,width,height);
        format.setInteger(MediaFormat.KEY_COLOR_FORMAT,MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        format.setInteger(MediaFormat.KEY_BIT_RATE,preset==0?7_000_000:preset==1?14_000_000:22_000_000);
        format.setInteger(MediaFormat.KEY_FRAME_RATE,fps);
        format.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER,(float)fps);
        format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL,1);
        format.setInteger(MediaFormat.KEY_MAX_B_FRAMES,0);
        format.setInteger(MediaFormat.KEY_PRIORITY,0);
        encoder=MediaCodec.createEncoderByType(AVC);
        encoder.configure(format,null,null,MediaCodec.CONFIGURE_FLAG_ENCODE);
        surface=encoder.createInputSurface();
        encoder.start();
    }

    private boolean setupAudio(){
        try{
            AudioPlaybackCaptureConfiguration config=new AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .excludeUid(android.os.Process.myUid()).build();
            AudioFormat sink=new AudioFormat.Builder().setSampleRate(48000)
                .setChannelMask(AudioFormat.CHANNEL_IN_STEREO).setEncoding(AudioFormat.ENCODING_PCM_16BIT).build();
            int min=AudioRecord.getMinBufferSize(48000,AudioFormat.CHANNEL_IN_STEREO,AudioFormat.ENCODING_PCM_16BIT);
            if(min<=0)return false;
            playback=new AudioRecord.Builder().setAudioPlaybackCaptureConfig(config)
                .setAudioFormat(sink).setBufferSizeInBytes(Math.max(19200,min*2)).build();
            if(playback.getState()!=AudioRecord.STATE_INITIALIZED)return false;
            playback.startRecording();
            return playback.getRecordingState()==AudioRecord.RECORDSTATE_RECORDING;
        }catch(RuntimeException denied){return false;}
    }
    private void pumpAudio(){
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO);
        byte[] audio=new byte[3840]; // 20 ms of 48 kHz stereo s16le
        try{
            while(!closed&&Bridge.live(id)){
                int n=playback.read(audio,0,audio.length,AudioRecord.READ_BLOCKING);
                if(n<0)break;
                if(n==0){SystemClock.sleep(4);continue;}
                long pts=System.nanoTime()/1000-n*1_000_000L/192000;
                if(Bridge.packet(id,true,false,pts,audio,n)==0)break;
            }
        }catch(RuntimeException ignored){
            // Revoking playback permission must never select another source.
        }finally{
            if(!closed&&Bridge.live(id))CastService.summary=profile()+" · звук недоступен";
        }
    }

    private String profile(){return height+"p · "+fps+" кадр/с";}
    void run(int preset, boolean audioRequested, boolean audioAllowed,boolean microphone) throws IOException{
        for(int p=preset;;p--){
            try{configure(p);break;}
            catch(IOException|RuntimeException ex){releaseCodec();if(p==0)throw ex;}
        }
        // Exactly one virtual display per projection. Horizon supplies frames
        // via its compositor and does not guarantee VirtualDisplay.resize().
        display=projection.createVirtualDisplay("OrbitDesk Cast",width,height,density,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,surface,null,null);
        if(display==null)throw new IOException("No display");
        boolean sound=audioRequested&&audioAllowed&&setupAudio();
        CastService.summary=profile()+(sound?" · звук игры":audioRequested?" · звук недоступен":" · без звука");
        if(!Bridge.begin(id,width,height,fps,sound,true,microphone))return;
        // The player checks live() on entry. Start it only after this session is live.
        mic=new Voice(id,microphone);
        pc=new PcSound(id);
        if(sound){
            audioWorker=new Thread(this::pumpAudio,"cast-playback");
            audioWorker.start();
        }
        MediaCodec.BufferInfo info=new MediaCodec.BufferInfo();
        long started=SystemClock.elapsedRealtime();
        while(Bridge.live(id)){
            int index=encoder.dequeueOutputBuffer(info,30_000);
            if(index==MediaCodec.INFO_OUTPUT_FORMAT_CHANGED){
                MediaFormat out=encoder.getOutputFormat();
                ByteArrayOutputStream csd=new ByteArrayOutputStream();
                for(int i=0;i<2;i++){
                    ByteBuffer b=out.getByteBuffer("csd-"+i);
                    if(b!=null)writeAnnex(csd,b.duplicate());
                }
                if(csd.size()>0)headers=csd.toByteArray();
            }else if(index>=0){
                try{
                    if((info.flags&MediaCodec.BUFFER_FLAG_END_OF_STREAM)!=0)break;
                    if(info.size>0&&info.size<=MAX_PICTURE){
                        ByteBuffer data=encoder.getOutputBuffer(index);
                        if(data!=null)send(data,info);
                    }else if(info.size>MAX_PICTURE)requestSync();
                }finally{encoder.releaseOutputBuffer(index,false);}
            }
            if(!wasLive&&SystemClock.elapsedRealtime()-started>18000){
                Bridge.end(id,"Quest не передал изображение. Закройте другую трансляцию и повторите.");
                return;
            }
        }
    }
    private void requestSync(){
        long now=SystemClock.elapsedRealtime();
        if(now-lastSync<350)return;
        lastSync=now;
        Bundle b=new Bundle();b.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME,0);
        try{encoder.setParameters(b);}catch(RuntimeException ignored){}
    }
    private void send(ByteBuffer buffer, MediaCodec.BufferInfo info){
        ByteBuffer b=buffer.duplicate();b.position(info.offset);b.limit(info.offset+info.size);
        boolean key=(info.flags&MediaCodec.BUFFER_FLAG_KEY_FRAME)!=0;
        boolean config=(info.flags&MediaCodec.BUFFER_FLAG_CODEC_CONFIG)!=0;
        ByteArrayOutputStream out=new ByteArrayOutputStream(info.size+(key?headers.length:0)+4);
        if(key&&!config)out.write(headers,0,headers.length);
        writeAnnex(out,b);
        byte[] frame=out.toByteArray();
        if(config&&!key){headers=frame;return;}
        if(frame.length>MAX_PICTURE||frame.length<5){requestSync();return;}
        long now=System.nanoTime()/1000, pts=info.presentationTimeUs;
        if(pts<=0||pts>now+50000||pts<now-500000)pts=now;
        int result=Bridge.packet(id,false,key,pts,frame,frame.length);
        if(result==2)requestSync();
        if(result==1)wasLive=true;
    }
    private static void writeAnnex(ByteArrayOutputStream out,ByteBuffer b){
        byte[] payload=new byte[b.remaining()];b.get(payload);
        int n=payload.length;
        if(n==0)return;
        if(n>=3&&payload[0]==0&&payload[1]==0&&(payload[2]==1||(n>=4&&payload[2]==0&&payload[3]==1))){
            out.write(payload,0,n);return;
        }
        // Some encoders supply 4-byte length-prefixed units instead of Annex B.
        int pos=0;
        while(pos+4<n){
            int len=ByteBuffer.wrap(payload,pos,4).getInt();
            if(len<=0||len>n-pos-4)break;
            payload[pos]=payload[pos+1]=payload[pos+2]=0;payload[pos+3]=1;
            pos+=4+len;
        }
        if(pos==0){out.write(0);out.write(0);out.write(0);out.write(1);}
        out.write(payload,0,n);
    }
    private void releaseCodec(){
        if(encoder!=null){
            try{encoder.stop();}catch(RuntimeException ignored){}
            try{encoder.release();}catch(RuntimeException ignored){}
            encoder=null;
        }
        if(surface!=null){surface.release();surface=null;}
    }
    @Override public void close(){
        closed=true;
        if(mic!=null)mic.close();
        if(pc!=null)pc.close();
        if(display!=null){try{display.release();}catch(RuntimeException ignored){}}
        if(playback!=null){
            try{playback.stop();}catch(RuntimeException ignored){}
            if(audioWorker!=null){
                try{audioWorker.join(600);}catch(InterruptedException e){Thread.currentThread().interrupt();}
            }
            try{playback.release();}catch(RuntimeException ignored){}
        }
        releaseCodec();
    }
}
