package local.orbitdesk.cast;

import static local.orbitdesk.cast.UiText.tr;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Handler;
import android.os.FileObserver;
import android.os.IBinder;
import android.os.Looper;
import org.json.JSONObject;

/** Foreground for Android, independent of the visible panel and of OpenXR. */
public final class CastService extends Service {
    static final String START="local.orbitdesk.cast.START";
    private static final String STOP="local.orbitdesk.cast.STOP", CHANNEL="cast";
    private static volatile java.util.function.Supplier<String> details=()->"";
    static void profile(int height,int fps,boolean sound,boolean requested){
        details=()->height+"p · "+fps+tr(" fps"," кадр/с")+
            (sound?tr(" · game audio"," · звук игры"):requested?tr(" · audio unavailable"," · звук недоступен"):tr(" · muted"," · без звука"));
    }
    static String summary(){return details.get();}
    // Only the main looper can transfer ownership between sessions. A notification
    // action gets a new Android startId even though it controls the same session.
    private final Handler ui=new Handler(Looper.getMainLooper());
    private long active;
    private FileObserver preferences;
    private boolean audioOnly,withMic,noticeRussian;
    private int lastCommand;
    private void finishSession(long id){
        ui.post(()->{
            if(active!=id)return;
            active=0;
            stopSelf(lastCommand);
        });
    }
    private static final String MUTE="local.orbitdesk.cast.MUTE";
    private static final int NOTICE=38;
    // Non-exported. The VR dock can only observe service lifetime.
    private final IBinder presence=new android.os.Binder();
    @Override public IBinder onBind(Intent command){return presence;}

    @Override public void onCreate(){
        super.onCreate();
        UiText.language(this,-1);
        // The VR menu can change the language while this process is in
        // the background. Update the existing notice without starting a session.
        preferences=new FileObserver(getFilesDir(),FileObserver.MOVED_TO){
            @Override public void onEvent(int event,String path){
                if("ui-language".equals(path))ui.post(()->{
                    if(active==0||!UiText.language(CastService.this,-1)||noticeRussian==UiText.isRussian())return;
                    NotificationManager nm=getSystemService(NotificationManager.class);
                    if(nm.areNotificationsEnabled())nm.notify(NOTICE,notice(active,audioOnly,withMic));
                });
            }
        };
        preferences.startWatching();
    }
    private Notification notice(long id,boolean only,boolean mic){
        noticeRussian=UiText.isRussian();
        NotificationManager nm=getSystemService(NotificationManager.class);
        NotificationChannel channel=new NotificationChannel(CHANNEL,tr("OrbitDesk background mode", "Фоновый режим OrbitDesk"),NotificationManager.IMPORTANCE_LOW);
        channel.setSound(null,null);nm.createNotificationChannel(channel);
        int flags=PendingIntent.FLAG_IMMUTABLE|PendingIntent.FLAG_UPDATE_CURRENT;
        PendingIntent open=PendingIntent.getActivity(this,0,Panel.intent(this),flags);
        PendingIntent stop=PendingIntent.getService(this,(int)id,new Intent(this,CastService.class)
            .setAction(STOP).putExtra("id",id),flags);
        Notification.Builder builder=new Notification.Builder(this,CHANNEL)
            .setSmallIcon(getApplicationInfo().icon).setContentTitle(tr("OrbitDesk · Background mode", "OrbitDesk · Фоновый режим"))
            .setContentText((only?tr("PC audio", "Звук ПК"):tr("Quest screen sharing", "Показ экрана Quest"))+(mic?tr(" · Microphone session", " · Сеанс с микрофоном"):"")).setOngoing(true)
            .setContentIntent(open).setCategory(Notification.CATEGORY_SERVICE)
            .addAction(new Notification.Action.Builder(null,tr("Stop", "Остановить"),stop).build());
        if(mic){
            PendingIntent mute=PendingIntent.getService(this,(int)id,new Intent(this,CastService.class)
                .setAction(MUTE).putExtra("id",id),flags);
            builder.addAction(new Notification.Action.Builder(null,tr("Turn off mic", "Выключить микрофон"),mute).build());
        }
        return builder.setOnlyAlertOnce(true).build();
    }
    private void foreground(long id,boolean only,boolean mic){
        audioOnly=only;withMic=mic;
        int type=ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK;
        if(mic&&android.os.Build.VERSION.SDK_INT>=30)type|=ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
        if(!only)type|=ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION;
        startForeground(NOTICE,notice(id,only,mic),type);
    }
    @Override public int onStartCommand(Intent intent,int flags,int startId){
        lastCommand=startId;
        long id=intent==null?0:intent.getLongExtra("id",0);
        if(intent!=null&&MUTE.equals(intent.getAction())){
            if(id==active)Voice.switchMic(id,false);
            if(active==0)stopSelf(startId);
            return START_NOT_STICKY;
        }
        if(intent!=null&&STOP.equals(intent.getAction())){
            if(id==active&&id!=0)Bridge.end(id,tr("Session stopped.", "Сеанс остановлен."));
            if(id==active||active==0)stopSelf(startId);
            return START_NOT_STICKY;
        }
        if(active!=0&&active==id)return START_NOT_STICKY;
        JSONObject s=Bridge.state();
        if(id<=0||s.optLong("id")!=id||!"consent".equals(s.optString("phase"))||!START.equals(intent.getAction())){
            if(active==0)stopSelf(startId);
            return START_NOT_STICKY;
        }
        // A new consent can only belong to the current native session.
        // Old worker completions are ignored once ownership has changed.
        active=id;
        try{
            boolean only=intent.getBooleanExtra("only",false);
            boolean mic=intent.getBooleanExtra("mic",false)&&s.optBoolean("voiceCapable")
                &&checkSelfPermission(Manifest.permission.RECORD_AUDIO)==PackageManager.PERMISSION_GRANTED;
            foreground(id,only,mic);
            PcSound.volume=Math.max(0,Math.min(100,intent.getIntExtra("volume",85)));
            if(only){
                if(!Bridge.begin(id,0,0,0,false,true,mic))throw new IllegalStateException();
                new Thread(()->{
                    try(Voice voice=new Voice(id,mic);PcSound pc=new PcSound(id)){
                        while(Bridge.live(id)&&!PcSound.failed)android.os.SystemClock.sleep(60);
                        if(PcSound.failed)Bridge.end(id,tr("Quest could not play audio. Reconnect to try again.", "Quest не смог воспроизвести звук. Подключитесь ещё раз."));
                    }catch(RuntimeException e){
                        Bridge.end(id,tr("Could not open the Quest audio device.", "Не удалось открыть аудиоустройство Quest."));
                    }finally{
                        Bridge.end(id,tr("Audio session ended.", "Прослушивание завершено."));finishSession(id);
                    }
                },"cast-listen").start();
                return START_NOT_STICKY;
            }
            Intent data=intent.getParcelableExtra("projection");
            if(data==null)throw new IllegalArgumentException();
            MediaProjection token=getSystemService(MediaProjectionManager.class)
                .getMediaProjection(Activity.RESULT_OK,data);
            if(token==null)throw new SecurityException();
            MediaProjection.Callback callback=new MediaProjection.Callback(){
                @Override public void onStop(){Bridge.end(id,tr("The system stopped screen sharing.", "Система завершила показ экрана."));}
            };
            token.registerCallback(callback,new Handler(Looper.getMainLooper()));
            int profile=Math.max(0,Math.min(2,intent.getIntExtra("quality",1)));
            boolean sound=intent.getBooleanExtra("audio",false);
            boolean allowed=checkSelfPermission(Manifest.permission.RECORD_AUDIO)==PackageManager.PERMISSION_GRANTED;
            int dpi=getResources().getDisplayMetrics().densityDpi;
            new Thread(()->{
                try(Capture capture=new Capture(id,dpi,token)){
                    capture.run(profile,sound,allowed,mic);
                }catch(Exception e){
                    android.util.Log.w("OrbitCast","Video pipeline: "+e.getClass().getSimpleName());
                    Bridge.end(id,tr("Quest could not start capture. Check permission and retry at 720p.", "Quest не запустил захват. Проверьте разрешение и повторите с 720p."));
                }finally{
                    Bridge.end(id,tr("Sharing ended.", "Показ завершён."));
                    try{token.unregisterCallback(callback);}catch(RuntimeException ignored){}
                    try{token.stop();}catch(RuntimeException ignored){}
                    finishSession(id);
                }
            },"cast-avc").start();
        }catch(RuntimeException e){
            android.util.Log.w("OrbitCast","Projection: "+e.getClass().getSimpleName());
            Bridge.end(id,tr("Quest blocked this session.", "Quest не разрешил запуск сеанса."));finishSession(id);
        }
        return START_NOT_STICKY;
    }
    @Override public void onDestroy(){
        if(preferences!=null)preferences.stopWatching();
        if(active!=0)Bridge.end(active,tr("Session stopped.", "Сеанс остановлен."));
        active=0;
        stopForeground(STOP_FOREGROUND_REMOVE);
        super.onDestroy();
    }
}
