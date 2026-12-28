package local.orbitdesk.fixture;
import android.app.Activity;
import android.graphics.*;
import android.media.*;
import android.os.*;
import android.view.*;
public final class Pattern extends Activity{
    private volatile boolean active;
    public void onCreate(Bundle b){
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        setContentView(new View(this){
            Paint p=new Paint();
            @Override protected void onDraw(Canvas c){
                long n=SystemClock.uptimeMillis();
                c.drawColor((n/600)%2==0?0xff127854:0xff604419);
                p.setTextSize(34);p.setColor(0xffffffff);
                c.drawText("CAST TEST  "+n,60,220,p);
                c.drawCircle(240+160*(float)Math.sin(n/150.),getHeight()/2f,80,p);
                postInvalidateDelayed(32);
            }
        });
    }
    public void onResume(){
        super.onResume();active=true;
        new Thread(()->{
            AudioTrack track=new AudioTrack.Builder().setAudioAttributes(new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setAllowedCapturePolicy(AudioAttributes.ALLOW_CAPTURE_BY_ALL).build())
              .setAudioFormat(new AudioFormat.Builder().setSampleRate(48000).setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
              .setBufferSizeInBytes(19200).build();
            short[] test=new short[9600];
            for(int i=0;i<4800;i++){
                test[i*2]=(short)(1600*Math.sin(i*Math.PI*2*400/48000.));
                test[2*i+1]=(short)(1600*Math.sin(i*Math.PI*2*700/48000.));
            }
            track.play();
            while(active)if(track.write(test,0,test.length)<0)break;
            track.stop();track.release();
        }).start();
    }
    public void onPause(){active=false;super.onPause();}
}
