package local.orbitdesk.cast;

import android.content.Context;

/** The panel and service share a process. Only the app-private language
 * preference is shared with the separate VR process. */
final class UiText {
    private UiText() {}
    private static volatile boolean russian;

    static boolean isRussian(){return russian;}
    static String tr(String en,String ru){return russian?ru:en;}

    static boolean language(Context context,int selection){
        int next=Bridge.language(context.getFilesDir().getAbsolutePath(),selection);
        if(next<0)return false;
        russian=next==1;
        return true;
    }
}
