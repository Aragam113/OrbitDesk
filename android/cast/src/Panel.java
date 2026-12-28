package local.orbitdesk.cast;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.media.projection.MediaProjectionConfig;
import android.media.projection.MediaProjectionManager;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import java.net.Inet4Address;
import java.util.ArrayList;
import org.json.JSONObject;

/** A resizable Horizon panel. It only owns discovery and permission dialogs. */
public final class Panel extends Activity {
    private static final int REQUEST_PERMISSIONS=7, REQUEST_CAPTURE=8;
    private static final int INK=0xffedf5fc, MUTED=0xffacbed0, GREEN=0xff67e8c5,
            DARK=0xff0d121e, SURFACE=0xff171f2f, SUB=0xff27364b;
    private static final String[] QUALITY={"720p · 30","1080p · 30","1080p · 60"};
    private final Handler ui=new Handler(Looper.getMainLooper());
    private WifiManager.MulticastLock discovery;
    private TextView title, info, big, note, pill;
    private Button main, secondary, more, refresh;
    private LinearLayout advanced, extra;
    private TextView address;
    private boolean expanded, fromVr, showingCast, openingVr, compact;
    private CheckBox audio, microphone;
    private Button toggleMic;
    private boolean requestMic;
    private LinearLayout settings, options, pcControls;
    private Button screenMode, audioMode;
    private TextView pcState, volumeLabel;
    private boolean only;
    private final Button[] presets=new Button[3];
    private int quality;
    private long id, requesting;
    private String phase="", code="", localError="";
    private boolean handedOff;
    private long pausedDiscovery;
    private final Runnable resumeDiscovery=()->{
        JSONObject s=Bridge.state();
        if(showingCast&&pausedDiscovery>0&&pausedDiscovery==s.optLong("id")&&"ended".equals(s.optString("phase"))){
            startDiscovery();
            render();
        }
        pausedDiscovery=0;
    };
    private final Runnable tick=new Runnable() {
        public void run(){ render(); ui.postDelayed(this,350); }
    };

    private int dp(int d){return Math.round(d*getResources().getDisplayMetrics().density);}
    private GradientDrawable box(int color, int radius) {
        GradientDrawable d=new GradientDrawable();
        d.setCornerRadius(dp(radius)); d.setColor(color); return d;
    }
    private LinearLayout row(LinearLayout parent, boolean vertical, int gap){
        LinearLayout l=new LinearLayout(this);
        l.setOrientation(vertical?LinearLayout.VERTICAL:LinearLayout.HORIZONTAL);
        l.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(-1,-2); p.topMargin=dp(gap);
        parent.addView(l,p); return l;
    }
    private TextView label(LinearLayout l,String text,int size,int tint,boolean bold,int gap){
        TextView t=new TextView(this);
        t.setText(text); t.setTextSize(size); t.setTextColor(tint); t.setLineSpacing(0,1.08f);
        t.setTypeface(Typeface.create("sans-serif-medium",bold?Typeface.BOLD:Typeface.NORMAL));
        LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(-2,-2);p.topMargin=dp(gap);
        l.addView(t,p); return t;
    }
    private Button action(LinearLayout l,String text,int weight,Runnable fn){
        Button b=new Button(this);
        b.setAllCaps(false); b.setText(text); b.setTextSize(17); b.setPadding(dp(9),dp(8),dp(9),dp(8));
        b.setMinHeight(dp(54)); b.setMinimumHeight(dp(54));
        b.setOnClickListener(v->fn.run()); style(b,false);
        LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(0,-2,weight);
        if(l.getChildCount()>0)p.leftMargin=dp(10);
        l.addView(b,p); return b;
    }
    private void style(Button b,boolean accent){
        int bg=accent?GREEN:SUB;
        b.setBackground(new android.graphics.drawable.RippleDrawable(
                android.content.res.ColorStateList.valueOf(0x337cbeff),box(bg,14),null));
        b.setTextColor(accent?DARK:INK);
    }
    private void choose(int i){
        quality=i;
        for(int k=0;k<3;k++){style(presets[k],i==k);presets[k].setSelected(i==k);}
    }
    private void mode(boolean listen){
        only=listen;
        style(screenMode,!listen);screenMode.setSelected(!listen);
        style(audioMode,listen);audioMode.setSelected(listen);
        options.setVisibility(listen?View.GONE:View.VISIBLE);
        audio.setVisibility(listen?View.GONE:View.VISIBLE);
    }
    private void soundControls(LinearLayout root){
        pcControls=row(root,true,12);
        pcState=label(pcControls,"",17,GREEN,true,0);
        LinearLayout volumeRow=row(pcControls,false,4);
        volumeLabel=label(volumeRow,"",16,INK,false,0);
        volumeLabel.setWidth(dp(110));
        SeekBar volume=new SeekBar(this);
        volume.setContentDescription("Громкость звука с ПК");
        volume.setMax(100);
        volume.setProgressTintList(android.content.res.ColorStateList.valueOf(GREEN));
        volume.setThumbTintList(android.content.res.ColorStateList.valueOf(GREEN));
        PcSound.volume=getPreferences(0).getInt("pcVolume",85);
        volume.setProgress(PcSound.volume);
        volumeLabel.setText("ПК  "+PcSound.volume+" %");
        volume.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
            @Override public void onProgressChanged(SeekBar bar,int v,boolean byUser){
                if(byUser){
                    PcSound.volume=v;
                    volumeLabel.setText("ПК  "+v+" %");
                    getPreferences(0).edit().putInt("pcVolume",v).apply();
                }
            }
            @Override public void onStartTrackingTouch(SeekBar bar){}
            @Override public void onStopTrackingTouch(SeekBar bar){}
        });
        volumeRow.addView(volume,new LinearLayout.LayoutParams(0,dp(54),1));
        toggleMic=action(row(pcControls,false,0),"Микрофон Quest",1,()->{
            Voice.switchMic(id,!Voice.enabled(id));render();
        });
    }
    private void soundState(JSONObject s){
        String status;
        switch(s.optInt("pc",-1)){
            case 1: status="Включите «Звук ПК в Quest» на компьютере";break;
            case 2: status=PcSound.failed?"Не удалось включить звук. Переподключитесь.":
                PcSound.volume==0?"Звук ПК приглушён":PcSound.audible?"Звук ПК поступает в шлем":"Подключено · ждём звук ПК";break;
            case 3: status="Не удалось передать звук. Проверьте Cast на ПК.";break;
            default: status="Ждём звук. Проверьте подключение и версию Cast на ПК.";
        }
        if(!status.contentEquals(pcState.getText()))pcState.setText(status);
    }
    private ScrollView scroll;
    private LinearLayout home, choices, details;
    private TextView network, name;
    private Button back, enter;
    private long openedSession, pairVisibleAt;

    public static Intent intent(android.content.Context context){
        // Display the controls only. Never accept a peer, session ID or grant from an Intent.
        return new Intent(context,Panel.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            .putExtra("showCast",true);
    }
    private void openVr(){
        if(openingVr||isFinishing())return;
        String p=Bridge.state().optString("phase");
        if("consent".equals(p)||"pair".equals(p)){render();return;}
        openingVr=true;
        try{
            startActivity(new Intent(this,local.orbitdesk.quest.Immersive.class)
                .setAction(Intent.ACTION_MAIN).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            // The Cast service is started, not bound. Only remove the panel's own task.
            finishAndRemoveTask();
        }catch(RuntimeException e){
            openingVr=false;
            android.widget.Toast.makeText(this,"Не удалось открыть VR. Повторите из дома Quest.",
                android.widget.Toast.LENGTH_LONG).show();
        }
    }
    private void leavePanel(){
        if("consent".equals(phase))return;
        if(fromVr)finishAndRemoveTask();
        else page(false);
    }
    private void page(boolean cast){
        JSONObject state=Bridge.state();
        String p=state.optString("phase");
        if("consent".equals(p))cast=true;
        if(!cast) {
            pausedDiscovery=0;
            ui.removeCallbacks(resumeDiscovery);
            if("waiting".equals(p)||"pair".equals(p))Bridge.end(state.optLong("id"),"Панель закрыта.");
            multicast(false);
            fromVr=false;
            expanded=false;
        }
        showingCast=cast;
        home.setVisibility(cast?View.GONE:View.VISIBLE);
        details.setVisibility(cast?View.VISIBLE:View.GONE);
        name.setText(cast?(compact?"Фон":"Фоновый режим"):"OrbitDesk");
        back.setText(fromVr?"← К экранам":"← Режимы");
        back.setVisibility(cast?View.VISIBLE:View.GONE);
        scroll.scrollTo(0,0);
        if(cast&&("idle".equals(p)||"ended".equals(p)))startDiscovery();
        ui.post(this::render);
    }
    private final class ModeCard extends LinearLayout {
        private final ModeArt art;
        private final LinearLayout copy;
        private final TextView heading;
        ModeCard(boolean cast,String title,String body,Runnable fn){
            super(Panel.this);
            int tint=cast?0xffffb578:GREEN;
            setGravity(Gravity.CENTER_VERTICAL);
            GradientDrawable bg=box(SURFACE,20);bg.setStroke(dp(1),0xff30445a);
            setBackground(new android.graphics.drawable.RippleDrawable(
                android.content.res.ColorStateList.valueOf(0x467cbeff),bg,null));
            setOnClickListener(v->fn.run());setFocusable(true);
            setContentDescription(title+". "+body);
            art=new ModeArt(Panel.this,cast);addView(art);
            copy=row(this,true,0);
            LinearLayout text=row(copy,false,7);
            heading=label(text,title,22,INK,true,0);
            heading.setLayoutParams(new LayoutParams(0,-2,1));
            label(text,"↗",24,tint,true,0);
            label(copy,body,16,MUTED,false,6);
        }
        void arrange(boolean narrow){
            setOrientation(narrow?HORIZONTAL:VERTICAL);
            setPadding(dp(narrow?12:20),dp(narrow?6:12),dp(narrow?14:20),dp(narrow?12:20));
            art.setLayoutParams(narrow?new LayoutParams(dp(88),dp(76)):new LayoutParams(-1,dp(136)));
            LayoutParams body=narrow?new LayoutParams(0,-2,1):new LayoutParams(-1,-2);
            if(narrow)body.leftMargin=dp(12);
            copy.setLayoutParams(body);
            heading.setTextSize(narrow?19:22);
        }
    }
    private void fit(int width){
        boolean narrow=width<dp(620);
        compact=narrow;
        name.setText(showingCast?(compact?"Фон":"Фоновый режим"):"OrbitDesk");
        choices.setOrientation(narrow?LinearLayout.VERTICAL:LinearLayout.HORIZONTAL);
        for(int i=0;i<choices.getChildCount();i++){
            LinearLayout.LayoutParams lp=narrow?new LinearLayout.LayoutParams(-1,-2):
                new LinearLayout.LayoutParams(0,-1,1);
            if(i!=0){if(narrow)lp.topMargin=dp(12);else lp.leftMargin=dp(16);}
            ModeCard card=(ModeCard)choices.getChildAt(i);
            card.setLayoutParams(lp);card.arrange(narrow);
        }
        int side=dp(narrow?16:28);
        ((View)home.getParent()).setPadding(side,dp(narrow?12:20),side,dp(20));
        name.setTextSize(narrow?18:22);
        pill.setTextSize(narrow?12:14);
        big.setTextSize(narrow?27:34);
        for(Button b:presets)b.setTextSize(narrow?13:17);
        for(Button b:new Button[]{screenMode,audioMode,main,secondary,enter,refresh})b.setTextSize(narrow?15:17);
    }
    private void buildHome(LinearLayout root){
        home=row(root,true,0);
        label(home,"Выберите режим",30,INK,true,24);
        choices=row(home,false,16);
        choices.addView(new ModeCard(false,"ПК в шлеме","Мониторы Windows и SteamVR",this::openVr));
        choices.addView(new ModeCard(true,"Фоновый режим","Игры Quest на ПК и Discord в шлеме",()->page(true)));
        network=label(home,"",16,MUTED,false,20);
    }
    @Override protected void onNewIntent(Intent intent){
        super.onNewIntent(intent);
        setIntent(intent);
        fromVr=intent.getBooleanExtra("fromVr",false);
        String current=Bridge.state().optString("phase");
        page(intent.getBooleanExtra("showCast",false)||"live".equals(current)||
            "pair".equals(current)||"consent".equals(current));
        render();
    }
    @Override public void onBackPressed(){
        if("consent".equals(phase)){cancel();return;}
        if(showingCast){leavePanel();return;}
        moveTaskToBack(true);
    }
    @Override public void onCreate(Bundle saved){
        super.onCreate(saved);
        getWindow().setStatusBarColor(DARK);
        getWindow().setNavigationBarColor(DARK);
        scroll=new ScrollView(this);
        scroll.setFillViewport(true); scroll.setBackgroundColor(DARK);
        LinearLayout root=new LinearLayout(this); root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(30),dp(22),dp(30),dp(26));scroll.addView(root,new ViewGroup.LayoutParams(-1,-2));
        LinearLayout header=row(root,false,0);
        android.widget.ImageView logo=new android.widget.ImageView(this);
        logo.setImageResource(getApplicationInfo().icon);
        header.addView(logo,new LinearLayout.LayoutParams(dp(42),dp(42)));
        name=label(header,"OrbitDesk",22,INK,true,0);
        name.setPadding(dp(6),0,dp(6),0);
        name.setLayoutParams(new LinearLayout.LayoutParams(0,-2,1));
        pill=label(header,"",14,GREEN,true,0);pill.setBackground(box(0xff183c3a,14));
        pill.setPadding(dp(14),dp(6),dp(14),dp(6));
        back=action(header,"← Режимы",1,this::leavePanel);
        back.setTextSize(15);
        LinearLayout.LayoutParams backSize=new LinearLayout.LayoutParams(-2,dp(44));
        backSize.leftMargin=dp(10);back.setLayoutParams(backSize);
        buildHome(root);
        details=row(root,true,0);
        LinearLayout card=row(details,true,12);
        card.setBackground(box(SURFACE,22)); card.setPadding(dp(20),dp(12),dp(20),dp(14));
        title=label(card,"",22,INK,true,0);
        big=label(card,"",36,GREEN,true,6);big.setTypeface(Typeface.MONOSPACE,Typeface.BOLD);
        info=label(card,"",16,MUTED,false,6);
        settings=row(details,true,12);
        LinearLayout modes=row(settings,false,0);
        screenMode=action(modes,"Показ игры",1,()->{mode(false);render();});
        audioMode=action(modes,"Только звук ПК",1,()->{mode(true);render();});
        microphone=new CheckBox(this);
        microphone.setText("Микрофон Quest для Discord");microphone.setTextSize(18);
        microphone.setTextColor(INK);microphone.setButtonTintList(android.content.res.ColorStateList.valueOf(GREEN));
        microphone.setMinHeight(dp(48));microphone.setChecked(false);
        settings.addView(microphone);
        soundControls(details);
        LinearLayout controls=row(details,false,10);
        main=action(controls,"",2,this::primary);
        secondary=action(controls,"Отменить",1,this::cancel);
        style(main,true);
        enter=action(row(details,false,6),"ПК в шлеме",1,this::openVr);
        note=label(details,"",15,MUTED,false,10);
        advanced=row(details,true,10);
        more=action(row(advanced,false,0),"Настройки",1,()->{expanded=!expanded;render();});
        more.setTextSize(15);
        extra=row(advanced,true,4);
        options=row(extra,false,6);
        for(int i=0;i<3;i++){final int index=i;presets[i]=action(options,QUALITY[i],1,()->{choose(index);render();});}
        choose(Math.max(0,Math.min(2,saved==null?getPreferences(0).getInt("quality",1):saved.getInt("quality",1))));
        audio=new CheckBox(this);audio.setText("Передавать звук игры на ПК");audio.setTextSize(17);
        audio.setTextColor(INK);audio.setButtonTintList(android.content.res.ColorStateList.valueOf(GREEN));
        audio.setMinHeight(dp(48));audio.setChecked(saved==null?getPreferences(0).getBoolean("audio",true):saved.getBoolean("audio",true));
        extra.addView(audio);
        LinearLayout connection=row(extra,false,8);
        address=label(connection,"",16,MUTED,false,0);
        address.setLayoutParams(new LinearLayout.LayoutParams(0,-2,2));
        refresh=action(connection,"Обновить адрес",1,this::refreshNetwork);
        audio.setOnCheckedChangeListener((b,v)->render());
        microphone.setOnCheckedChangeListener((b,v)->render());
        mode(saved==null?getPreferences(0).getBoolean("only",false):saved.getBoolean("only",false));
        fit(getResources().getDisplayMetrics().widthPixels);
        scroll.addOnLayoutChangeListener((v,l,t,x,y,ol,ot,ox,oy)->{
            if(x-l>0&&x-l!=ox-ol)fit(x-l);
        });
        if(saved!=null){
            requesting=saved.getLong("requesting");handedOff=saved.getBoolean("handed");
            requestMic=requesting!=0&&requesting==Bridge.state().optLong("id")&&saved.getBoolean("requestMic");
            expanded=saved.getBoolean("expanded");
        }
        setContentView(scroll);
        String current=Bridge.state().optString("phase");
        fromVr=saved!=null?saved.getBoolean("fromVr"):getIntent().getBooleanExtra("fromVr",false);
        boolean requested=saved!=null?saved.getBoolean("showCast"):getIntent().getBooleanExtra("showCast",false);
        page(requested||"live".equals(current)||"pair".equals(current)||"consent".equals(current));
        render();
    }

    private LinkAddress wifi(){
        ConnectivityManager cm=getSystemService(ConnectivityManager.class);
        if(cm==null)return null;
        for(Network n:cm.getAllNetworks()){
            NetworkCapabilities caps=cm.getNetworkCapabilities(n);
            LinkProperties props=cm.getLinkProperties(n);
            if(caps==null||props==null||!caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                    ||!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN))continue;
            for(LinkAddress a:props.getLinkAddresses()){
                if(a.getAddress() instanceof Inet4Address &&
                        (a.getAddress().isSiteLocalAddress()||a.getAddress().isLinkLocalAddress()))return a;
            }
        }
        return null;
    }
    private void multicast(boolean on){
        try {
            if(on&&discovery==null){
                WifiManager wm=getApplicationContext().getSystemService(WifiManager.class);
                if(wm!=null){
                    discovery=wm.createMulticastLock("orbit-cast-discovery");
                    discovery.setReferenceCounted(false);discovery.acquire();
                }
            }else if(!on&&discovery!=null){
                if(discovery.isHeld())discovery.release();discovery=null;
            }
        } catch(RuntimeException ignored){discovery=null;}
    }
    private void startDiscovery(){
        if(!showingCast)return;
        String p=Bridge.state().optString("phase");
        if(!"idle".equals(p)&&!"ended".equals(p))return;
        requesting=0; handedOff=false; localError="";pausedDiscovery=0;
        if(microphone.isChecked())microphone.setChecked(false);
        try{
            LinkAddress lan=wifi();
            if(lan==null || Bridge.listen(lan.getAddress().getHostAddress(),lan.getPrefixLength())==0)
                localError="Подключите Quest и ПК к одной домашней сети Wi-Fi.";
        } catch(RuntimeException e){ localError="Не удалось открыть Wi-Fi. Проверьте сеть."; }
    }
    private static void write(TextView view,String value){
        // Re-setting an unchanged label forces a layout pass and accessibility event.
        if(!value.contentEquals(view.getText()))view.setText(value);
    }
    private void render(){
        JSONObject s=Bridge.state();
        if("pair".equals(s.optString("phase"))&&(!"pair".equals(phase)||id!=s.optLong("id"))){
            // A tap that started on the discovery screen cannot grant the new request.
            pairVisibleAt=android.os.SystemClock.uptimeMillis();
            main.cancelPendingInputEvents();
            main.setPressed(false);
        }
        id=s.optLong("id");phase=s.optString("phase");code=s.optString("code");
        boolean waiting=phase.equals("waiting"), pair=phase.equals("pair"),
                consent=phase.equals("consent"),live=phase.equals("live");
        if((pair||consent||live&&openedSession!=id)&&!showingCast)page(true);
        if(live)openedSession=id;
        if(consent||live)expanded=false;
        multicast(showingCast&&waiting&&hasWindowFocus());
        if(!showingCast){
            write(pill,live?"ФОН ВКЛЮЧЁН":"ПО WI-FI");
            write(network,live?"Фоновый режим работает. Нажмите на него для управления.":
                "Уже смотрите рабочий стол? Нажмите «Фон» под монитором.");
            return;
        }
        back.setVisibility(consent?View.GONE:View.VISIBLE);
        enter.setVisibility(live&&!fromVr?View.VISIBLE:View.GONE);
        settings.setVisibility(waiting||pair?View.VISIBLE:View.GONE);
        pcControls.setVisibility(live?View.VISIBLE:View.GONE);
        main.setVisibility(consent||waiting?View.GONE:View.VISIBLE);
        boolean ready=!pair||android.os.SystemClock.uptimeMillis()-pairVisibleAt>=700;
        main.setEnabled(ready);main.setAlpha(ready?1f:.56f);
        secondary.setVisibility(pair||live||consent?View.VISIBLE:View.GONE);
        write(secondary,live?"Остановить":"Отменить");
        boolean quick=pair&&s.optBoolean("quick");
        boolean capable=waiting||pair&&s.optBoolean("voiceCapable");
        microphone.setVisibility(capable?View.VISIBLE:View.GONE);
        toggleMic.setVisibility(live&&s.optBoolean("mic")?View.VISIBLE:View.GONE);
        if(live&&s.optBoolean("mic"))write(toggleMic,Voice.label(id));
        if(!capable&&microphone.isChecked())microphone.setChecked(false);
        advanced.setVisibility(waiting||pair?View.VISIBLE:View.GONE);
        extra.setVisibility(expanded?View.VISIBLE:View.GONE);
        write(more,expanded?"Скрыть настройки":only?"Адрес и подключение":"Качество, звук игры и адрес");
        refresh.setVisibility(waiting?View.VISIBLE:View.GONE);
        write(address,"Quest    "+s.optString("local")+(pair?"    ·    ПК    "+s.optString("peer"):""));
        String hint=microphone.isChecked()?"Голос пойдёт на ПК. В Discord выберите CABLE Output.":
            only?"Без показа экрана и микрофона. Звук ПК включается в лаунчере.":
            audio.isChecked()?"Показ со звуком игры. Микрофон выключен.":
            "Звук игры и микрофон выключены.";
        big.setVisibility(pair&&!quick?View.VISIBLE:View.GONE);
        if(waiting){
            write(pill,"WI-FI");write(title,"Ищем ПК");
            write(info,"В OrbitDesk на компьютере откройте «Quest Cast».");
            write(note,hint);
        }else if(pair){
            write(pill,quick?"WI-FI":"ПРОВЕРКА");
            write(title,quick?"ПК найден":"Сверьте код на ПК");
            write(big,quick?"":code);
            write(info,"ПК  "+s.optString("peer")+"   ·   "+(only?"Экран Quest не передаётся.":"На ПК будут видны игра и системные окна."));
            write(main,quick?"Запустить фон":"Код совпадает");write(note,hint);
        }else if(consent){
            write(pill,"ЗАПУСК");write(title,only?"Подключаем звук ПК":"Разрешите показ экрана");
            write(info,only?"Уведомление позволит управлять фоном.":"Выберите весь экран, чтобы показ продолжился в игре.");
            write(note,requestMic?"Микрофон выбран на этот сеанс.":"Микрофон Quest выключен.");
        }else if(live){
            boolean listening=s.optBoolean("listenOnly");
            write(pill,listening?"АУДИО":"В ЭФИРЕ");
            write(title,"Фоновый режим включён");
            write(info,(listening?"Без показа экрана":"Показ игры   ·   "+CastService.summary)+
                "\nСверните панель и откройте игру в библиотеке Quest.");
            soundState(s);
            write(main,"Свернуть и играть");
            write(note,s.optBoolean("mic")?"Для Discord выберите CABLE Output на ПК.":
                requestMic?"Нет доступа к микрофону. Проверьте разрешение и подключитесь снова.":
                "Микрофон выключен. Для включения отметьте его при новом подключении.");
        }else{
            write(pill,"ПАУЗА");write(title,localError.isEmpty()?"Сеанс завершён":"Проверьте Wi-Fi");
            write(info,localError.isEmpty()?s.optString("message","Проверьте сеть и повторите."):localError);
            write(main,"Подключиться снова");write(note,"Показ и микрофон отключены.");
        }
    }

    private boolean micSelected(){
        JSONObject s=Bridge.state();
        return microphone.isChecked()&&s.optLong("id")==id&&s.optBoolean("voiceCapable");
    }
    private boolean allowed(String permission){
        return checkSelfPermission(permission)==PackageManager.PERMISSION_GRANTED;
    }
    private void refreshNetwork(){
        JSONObject s=Bridge.state();
        if(id!=s.optLong("id")||!"waiting".equals(s.optString("phase")))return;
        Bridge.end(id,"Обновление сети");
        pausedDiscovery=id;ui.removeCallbacks(resumeDiscovery);
        ui.postDelayed(resumeDiscovery,300);
    }
    private void primary(){
        if("live".equals(phase)){moveTaskToBack(true);return;}
        if("waiting".equals(phase)||"consent".equals(phase))return;
        if(!"pair".equals(phase)){startDiscovery();render();return;}
        if(!main.isEnabled()||android.os.SystemClock.uptimeMillis()-pairVisibleAt<700)return;
        boolean selected=micSelected();
        if(!Bridge.approve(id,code)) {render();return;}
        requestMic=selected;
        getPreferences(0).edit().putInt("quality",quality).putBoolean("audio",audio.isChecked()).putBoolean("only",only).apply();
        requesting=id; handedOff=false; render();
        ArrayList<String> permissions=new ArrayList<>();
        if((requestMic||(!only&&audio.isChecked()))&&!allowed(Manifest.permission.RECORD_AUDIO))permissions.add(Manifest.permission.RECORD_AUDIO);
        if(Build.VERSION.SDK_INT>=33&&!allowed(Manifest.permission.POST_NOTIFICATIONS))
            permissions.add(Manifest.permission.POST_NOTIFICATIONS);
        try{
            if(permissions.isEmpty())project();
            else requestPermissions(permissions.toArray(new String[0]),REQUEST_PERMISSIONS);
        }catch(RuntimeException e){Bridge.end(requesting,"Система не открыла окно разрешений.");}
    }
    private boolean pending(){
        JSONObject s=Bridge.state();
        return requesting!=0&&requesting==s.optLong("id")&&"consent".equals(s.optString("phase"))&&!handedOff;
    }
    private void project(){
        if(!pending())return;
        if(only){startCast(null);return;}
        try{
            MediaProjectionManager manager=getSystemService(MediaProjectionManager.class);
            Intent intent;
            if(Build.VERSION.SDK_INT>=34){
                try { intent=manager.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay()); }
                catch(RuntimeException ignored){intent=manager.createScreenCaptureIntent();}
            }else intent=manager.createScreenCaptureIntent();
            startActivityForResult(intent,REQUEST_CAPTURE);
        }catch(RuntimeException e){Bridge.end(requesting,"Система не открыла разрешение на показ экрана.");}
    }
    @Override public void onRequestPermissionsResult(int request,String[] permissions,int[] results){
        super.onRequestPermissionsResult(request,permissions,results);
        if(request==REQUEST_PERMISSIONS)project();
    }
    @Override protected void onActivityResult(int request,int result,Intent data){
        super.onActivityResult(request,result,data);
        if(request!=REQUEST_CAPTURE||!pending())return;
        if(result!=RESULT_OK||data==null){Bridge.end(requesting,"Показ экрана отменён.");return;}
        startCast(data);
    }
    private void startCast(Intent data){
        if(!pending())return;
        Intent command=new Intent(this,CastService.class).setAction(CastService.START)
            .putExtra("id",requesting).putExtra("projection",data)
            .putExtra("quality",quality).putExtra("audio",!only&&audio.isChecked())
            .putExtra("only",only).putExtra("volume",PcSound.volume).putExtra("mic",requestMic);
        try {startForegroundService(command);handedOff=true;}
        catch(RuntimeException e){Bridge.end(requesting,"Не удалось запустить фоновый сеанс.");}
    }
    private void cancel(){
        Bridge.end(id,"Сеанс остановлен.");
        if("live".equals(phase)||handedOff)stopService(new Intent(this,CastService.class));
        render();
    }
    @Override protected void onSaveInstanceState(Bundle out){
        super.onSaveInstanceState(out);
        out.putBoolean("showCast",showingCast);
        out.putBoolean("expanded",expanded);out.putBoolean("fromVr",fromVr);
        out.putBoolean("requestMic",requestMic);out.putLong("requesting",requesting);out.putBoolean("handed",handedOff);
        out.putBoolean("only",only);out.putInt("quality",quality);out.putBoolean("audio",audio.isChecked());
    }
    @Override protected void onResume(){
        super.onResume();ui.removeCallbacks(tick);ui.post(tick);
        // Returning from standby may restart discovery only, never capture.
        if(showingCast&&pausedDiscovery!=0)ui.postDelayed(resumeDiscovery,300);
    }
    @Override protected void onPause(){
        ui.removeCallbacks(tick);ui.removeCallbacks(resumeDiscovery);multicast(false);super.onPause();
    }
    @Override protected void onStop(){
        super.onStop();
        // An unattended panel cannot receive new requests. A pending system
        // dialog or a running projection belongs to the current session.
        if(!isChangingConfigurations()){
            JSONObject s=Bridge.state();
            String p=s.optString("phase");
            if(p.equals("waiting")||p.equals("pair"))pausedDiscovery=s.optLong("id");
            if(p.equals("waiting")||p.equals("pair")||(isFinishing()&&p.equals("consent")&&!handedOff))
                Bridge.end(s.optLong("id"),"Панель закрыта.");
        }
    }
}
