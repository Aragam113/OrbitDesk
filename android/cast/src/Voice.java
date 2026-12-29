package local.orbitdesk.cast;

import static local.orbitdesk.cast.UiText.tr;

import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.AudioRecordingConfiguration;
import android.media.MediaRecorder;
import android.os.Process;
import android.os.SystemClock;

/** Only a local, session-scoped opt-in can create this recorder. It owns
 * its own mono source. Game audio remains on the projection recorder. */
final class Voice implements AutoCloseable {
    private static final int RATE=48000, BYTES=960;
    private static final int MUTED=0, AUDIO=1, BUSY=2, FAILED=3;
    private static volatile Voice active;
    private final long id;
    private final Thread worker;
    private volatile int generation=1;
    private volatile boolean closed;
    private volatile int state=AUDIO;

    Voice(long session,boolean allowed){
        id=session;
        if(!allowed){worker=null;return;}
        active=this;
        worker=new Thread(this::run,"cast-quest-mic");worker.start();
    }
    static boolean enabled(long session){
        Voice v=active;
        return v!=null&&v.id==session&&!v.closed&&(v.generation&1)!=0;
    }
    static String label(long session){
        Voice v=active;
        if(v==null||v.id!=session)return tr("Connecting mic…", "Подключаем микрофон…");
        if(v.state==FAILED)return tr("Mic unavailable · retry", "Микрофон недоступен · повторить");
        if(!enabled(session))return tr("Turn on Quest mic", "Включить микрофон Quest");
        if(v.state==BUSY)return tr("Mic busy · turn off", "Микрофон занят · выключить");
        return tr("Turn off Quest mic", "Выключить микрофон Quest");
    }
    static void switchMic(long session,boolean on){
        Voice v=active;
        if(v!=null&&v.id==session)v.set(on);
    }
    private synchronized void set(boolean on){
        if(closed||!Bridge.live(id)||on==((generation&1)!=0))return;
        generation++;
        state=on?AUDIO:MUTED;
        if(!on)Bridge.voice(id,MUTED,null);
    }
    private AudioRecord open(){
        int channel=AudioFormat.CHANNEL_IN_MONO;
        int type=AudioFormat.ENCODING_PCM_16BIT;
        int min=AudioRecord.getMinBufferSize(RATE,channel,type);
        if(min<=0)throw new IllegalStateException();
        AudioFormat mono=new AudioFormat.Builder().setSampleRate(RATE).setEncoding(type)
            .setChannelMask(channel).build();
        AudioRecord record=new AudioRecord.Builder().setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
            .setAudioFormat(mono).setBufferSizeInBytes(Math.max(min*2,8*BYTES)).build();
        if(record.getState()!=AudioRecord.STATE_INITIALIZED){record.release();throw new IllegalStateException();}
        return record;
    }
    private void run(){
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO);
        byte[] pcm=new byte[BYTES];
        while(!closed&&Bridge.live(id)){
            int run=generation;
            if((run&1)==0){
                Bridge.voice(id,state,null);
                SystemClock.sleep(175);continue;
            }
            AudioRecord input=null;
            try{
                input=open();
                synchronized(this){
                    if(closed||run!=generation||!Bridge.live(id))continue;
                    input.startRecording();
                    if(input.getRecordingState()!=AudioRecord.RECORDSTATE_RECORDING)throw new IllegalStateException();
                }
                int used=0;
                long status=0,progress=SystemClock.elapsedRealtime();
                boolean silenced=false;
                while(!closed&&generation==run&&Bridge.live(id)){
                    long now=SystemClock.elapsedRealtime();
                    if(now>=status){
                        AudioRecordingConfiguration config=input.getActiveRecordingConfiguration();
                        silenced=config!=null&&config.isClientSilenced();
                        synchronized(this){
                            if(closed||generation!=run)break;
                            state=silenced?BUSY:AUDIO;
                            if(silenced)Bridge.voice(id,BUSY,null);
                        }
                        status=now+250;
                    }
                    int n=input.read(pcm,used,BYTES-used,AudioRecord.READ_NON_BLOCKING);
                    if(n<0||now-progress>2400)throw new IllegalStateException();
                    if(n==0){SystemClock.sleep(3);continue;}
                    used+=n;progress=now;
                    if(used==BYTES){
                        synchronized(this){
                            if(closed||generation!=run)break;
                            if(!silenced&&!Bridge.voice(id,AUDIO,pcm)&&Bridge.live(id))
                                throw new IllegalStateException();
                        }
                        used=0;
                    }
                }
            }catch(RuntimeException error){
                synchronized(this){
                    if(!closed&&generation==run){
                        generation++;state=FAILED;
                        Bridge.voice(id,FAILED,null);
                        android.util.Log.w("OrbitCast","Microphone: "+error.getClass().getSimpleName());
                    }
                }
            }finally{
                if(input!=null){
                    try{input.stop();}catch(RuntimeException ignored){}
                    input.release();
                }
                java.util.Arrays.fill(pcm,(byte)0);
            }
        }
    }
    @Override public void close(){
        closed=true;
        if(active==this)active=null;
        if(worker!=null){
            try{worker.join(500);}catch(InterruptedException e){Thread.currentThread().interrupt();}
        }
    }
}
