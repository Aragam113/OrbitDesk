package local.orbitdesk.cast;

import org.json.JSONObject;

final class Bridge {
    private Bridge() {}
    static { System.loadLibrary("orbit_cast"); }
    // -1 loads the Quest setting, 0 and 1 choose English and Russian.
    static native int language(String filesDir,int selection);
    static native long listen(String ip, int prefix);
    static native String status();
    static native boolean approve(long id, String code);
    static native boolean begin(long id, int width, int height, int fps, boolean audio, boolean receive, boolean mic);
    static native boolean voice(long id,int state,byte[] pcm);
    static native void output(long id,int status);
    static native int pull(long id,byte[] pcm);
    static native boolean live(long id);
    static native void end(long id, String why);
    static native int packet(long id, boolean audio, boolean key, long pts, byte[] payload, int size);

    static JSONObject state() {
        try { return new JSONObject(status()); }
        catch (Exception e) { return new JSONObject(); }
    }
}
