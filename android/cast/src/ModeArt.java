package local.orbitdesk.cast;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.view.View;

/** Scales with the panel. Decorative artwork, no touch handling or animation. */
final class ModeArt extends View {
    private final Paint p=new Paint(Paint.ANTI_ALIAS_FLAG);
    private final boolean cast;
    private static final int MINT=0xff70e5ca, PEACH=0xffffb578, IRIS=0xffaf9aff;
    private final int accent;

    ModeArt(Context context,boolean cast){
        super(context);
        this.cast=cast;accent=cast?PEACH:MINT;
        p.setStrokeCap(Paint.Cap.ROUND);p.setStrokeJoin(Paint.Join.ROUND);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
    }
    private Paint ink(int color,float width){
        p.setStyle(width>0?Paint.Style.STROKE:Paint.Style.FILL);
        p.setColor(color);p.setStrokeWidth(width);return p;
    }
    private void screen(Canvas c,float x,float y,float tilt,int tint){
        c.save();c.translate(x,y);c.rotate(tilt);
        c.drawRoundRect(-50,-32,50,31,7,7,ink(0xff111c30,0));
        c.drawRoundRect(-50,-32,50,31,7,7,ink(tint,2.4f));
        c.drawRoundRect(-44,-26,44,24,3,3,ink(tint&0x22ffffff,0));
        c.drawLine(-42,-15,42,-15,ink(tint&0x66ffffff,1));
        for(int x1=-36;x1<-19;x1+=6)c.drawCircle(x1,-21,1.3f,ink(tint,0));
        if(tilt==0){
            c.drawRoundRect(-35,-8,-12,16,2,2,ink(tint&0x66ffffff,0));
            c.drawLine(-4,-3,31,-3,ink(0xffcee2fb,3));
            c.drawLine(-4,5,21,5,ink(tint,3));
            c.drawLine(-4,13,11,13,ink(tint&0x99ffffff,3));
        }
        c.restore();
    }
    private void headset(Canvas c){
        c.save();c.rotate(-8,132,68);
        c.drawArc(new RectF(90,18,202,101),166,207,false,ink(0xff9aacc9,11));
        c.drawArc(new RectF(90,16,202,98),166,207,false,ink(0xffe6effc,7));
        c.drawRoundRect(171,43,217,72,8,8,ink(0xff8c9fb8,0));
        c.drawRoundRect(174,41,217,65,6,6,ink(0xffd6e6f8,0));
        c.drawLine(199,53,211,53,ink(0xff455a75,2));
        c.drawRoundRect(77,40,198,105,24,24,ink(0xff8199b7,0));
        c.drawRoundRect(75,35,194,100,24,24,ink(0xffdeebfb,0));
        c.drawRoundRect(80,39,188,94,23,23,ink(0xfff2f7ff,0));
        for(int x=100;x<175;x+=34){
            c.drawRoundRect(x-6,50,x+6,83,6,6,ink(0xff172236,0));
            c.drawCircle(x,58,3,ink(0xff435b85,0));c.drawCircle(x-1,57,1,ink(MINT,0));
            c.drawCircle(x,74,3,ink(0xff516789,0));c.drawCircle(x+1,73,1,ink(IRIS,0));
        }
        c.restore();
        c.drawCircle(38,88,4,ink(PEACH,0));
        for(int r=14;r<=40;r+=12)c.drawArc(new RectF(38-r,88-r,38+r,88+r),-90,84,false,ink(PEACH,3.8f));
    }
    @Override protected void onDraw(Canvas c){
        float scale=Math.min(getWidth()/268f,getHeight()/128f);
        c.save();c.translate(getWidth()/2f-134*scale,getHeight()/2f-64*scale);c.scale(scale,scale);
        for(int x=-14;x<=290;x+=13)for(int y=6;y<124;y+=13)c.drawCircle(x,y,.9f,ink(0x446986a3,0));
        c.save();c.rotate(-13,134,64);
        c.drawOval(new RectF(14,26,253,102),ink(accent&0x55ffffff,1));
        c.drawCircle(238,46,3.5f,ink(cast?MINT:PEACH,0));
        c.drawCircle(65,95,2.8f,ink(IRIS,0));c.restore();
        if(cast)headset(c);
        else{
            c.save();c.translate(134,64);c.scale(.79f,.79f);
            screen(c,-71,0,-10,IRIS);screen(c,71,0,10,IRIS);c.restore();
            screen(c,134,64,0,MINT);
            Path arrow=new Path();arrow.moveTo(151,71);arrow.lineTo(170,82);
            arrow.lineTo(161,84);arrow.lineTo(157,93);arrow.close();
            c.drawPath(arrow,ink(0xff111c30,3));c.drawPath(arrow,ink(0xffedf5ff,0));
        }
        c.restore();
    }
}
