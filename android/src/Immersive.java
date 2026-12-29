package local.orbitdesk.quest;

import android.app.NativeActivity;
import android.widget.Toast;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import local.orbitdesk.cast.CastService;
import local.orbitdesk.cast.Panel;

/** The native client owns this process. Capture lives in the separate :cast process. */
public final class Immersive extends NativeActivity {
    // Observe the private started service without creating it or keeping it alive.
    // The OpenXR thread reads a local boolean, never a remote Binder transaction.
    private volatile boolean casting;
    private boolean registered;
    private final ServiceConnection observer=new ServiceConnection(){
        @Override public void onServiceConnected(ComponentName name,IBinder service){casting=registered;}
        @Override public void onServiceDisconnected(ComponentName name){casting=false;}
        @Override public void onBindingDied(ComponentName name){casting=false;}
    };
    public boolean castActive(){return casting;}
    @Override protected void onStart(){
        super.onStart();
        registered=bindService(new Intent(this,CastService.class),observer,0);
    }
    @Override protected void onStop(){
        if(registered)unbindService(observer);
        registered=false;
        casting=false;
        super.onStop();
    }
    // Called on the OpenXR render thread only after an explicit button press.
    public void openCast(boolean russian) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            try {
                startActivity(Panel.intent(this).putExtra("fromVr",true));
            } catch (RuntimeException e) {
                Toast.makeText(this, russian?"Откройте OrbitDesk в библиотеке Quest.":"Open OrbitDesk in the Quest library.", Toast.LENGTH_SHORT).show();
            }
        });
    }
}
