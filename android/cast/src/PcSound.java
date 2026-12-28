package local.orbitdesk.cast;

import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Process;
import android.os.SystemClock;

/** Stereo playout for the authenticated PC session. No audio focus request:
 * a foreground Quest game keeps its own playback and independent volume. */
final class PcSound implements AutoCloseable {
    private static final int RATE=48000, FRAMES=240, BYTES=4*FRAMES;
    private static final int CHANNEL=AudioFormat.CHANNEL_OUT_STEREO;
    private static final int TYPE=AudioFormat.ENCODING_PCM_16BIT;
    static volatile int volume=85;
    static volatile boolean failed;
    static volatile long played;
    static volatile boolean audible;
    private static final int IDLE=0,PLAYING=1,MUTED=2,FAILED=3;
    private final long id;
    private final Thread worker;
    private volatile boolean closed;

    PcSound(long session){
        id=session;failed=false;audible=false;played=0;
        worker=new Thread(this::play,"cast-pc-output");
        worker.start();
    }
    private static AudioTrack stream(){
        int min=AudioTrack.getMinBufferSize(RATE,CHANNEL,TYPE);
        if(min<=0)throw new IllegalStateException();
        AudioAttributes attrs=new AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .setAllowedCapturePolicy(AudioAttributes.ALLOW_CAPTURE_BY_NONE)
            .build();
        AudioFormat format=new AudioFormat.Builder().setSampleRate(RATE)
            .setEncoding(TYPE).setChannelMask(CHANNEL).build();
        AudioTrack track=new AudioTrack.Builder().setAudioAttributes(attrs).setAudioFormat(format)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(Math.max(min,8*BYTES))
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY).build();
        if(track.getState()!=AudioTrack.STATE_INITIALIZED){
            track.release();throw new IllegalStateException();
        }
        // Keep only a few milliseconds in the Android mixer. The native
        // jitter buffer handles reorder and sequence loss before this queue.
        track.setBufferSizeInFrames(6*FRAMES);
        return track;
    }
    private void play(){
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO);
        byte[] pcm=new byte[BYTES];
        int offset=0,pending=0,applied=-1;
        AudioTrack output=null;
        long lastWrite=0,report=0;
        int previousHead=0,primed=0;
        boolean playing=false;
        try{
            while(!closed&&Bridge.live(id)){
                long now=SystemClock.elapsedRealtime();
                if(now>=report){
                    int head=playing?output.getPlaybackHeadPosition():0;
                    audible=playing&&head!=previousHead&&now-lastWrite<150;
                    previousHead=head;
                    Bridge.output(id,volume==0?MUTED:audible?PLAYING:IDLE);
                    report=now+240;
                }
                if(output!=null&&applied!=volume){
                    applied=volume;output.setVolume(applied/100f);
                }
                if(pending==0){
                    int result=Bridge.pull(id,pcm);
                    if(result==-1)break;
                    if(result<=0){
                        if((playing||primed>0)&&(result==-2||now-lastWrite>95)){
                            if(playing)output.pause();output.flush();playing=false;
                            primed=0;lastWrite=0;previousHead=0;audible=false;
                        }
                        SystemClock.sleep(playing?2:result==-2?16:4);
                        continue;
                    }
                    pending=result;offset=0;
                }
                if(output==null){
                    output=stream();applied=volume;output.setVolume(applied/100f);
                }
                int n=output.write(pcm,offset,pending,AudioTrack.WRITE_NON_BLOCKING);
                if(n<0)throw new IllegalStateException();
                if(!playing){
                    primed+=n;
                    // Prefill the hardware queue so the first device period
                    // has real samples even when the network delivers bursts.
                    if(primed>=4*BYTES||n==0){output.play();playing=true;}
                }
                if(n==0){
                    if(lastWrite!=0&&now-lastWrite>1200)throw new IllegalStateException();
                    SystemClock.sleep(2);continue;
                }
                offset+=n;pending-=n;lastWrite=SystemClock.elapsedRealtime();
                if(pending==0&&++played==60)
                    android.util.Log.i("OrbitCast","PC playback running: 48 kHz stereo");
            }
        }catch(RuntimeException e){
            failed=true;Bridge.output(id,FAILED);
            android.util.Log.w("OrbitCast","PC playout: "+e.getClass().getSimpleName());
        }finally{
            audible=false;
            if(output!=null){
                try{output.pause();output.flush();}catch(RuntimeException ignored){}
                output.release();
            }
        }
    }
    @Override public void close(){
        closed=true;
        try{worker.join(500);}catch(InterruptedException e){Thread.currentThread().interrupt();}
    }
}
