// Opt-in hardware check only. No XR access, network, screen recording,
// package install, writes or system settings. Accepts the local NVENC
// length-prefixed synthetic test pattern and sends it to a private surface.
#include <media/NdkMediaCodec.h>
#include <media/NdkMediaFormat.h>
#include <media/NdkImageReader.h>
#include <android/hardware_buffer.h>
#include <time.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include <unistd.h>
#define CHECK(v) do {if(!(v)){fprintf(stderr,"codec check failed at %d: %s\n",__LINE__,#v);return 1;}}while(0)
enum {COUNT=288, FPS=72, MAX_BYTES=4194304};
static uint64_t now_us(void){
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC,&t);
    return (uint64_t)t.tv_sec*1000000+t.tv_nsec/1000;
}
static int compare(const void *a,const void *b){
    uint64_t x=*(const uint64_t*)a,y=*(const uint64_t*)b;
    return (x>y)-(x<y);
}
static size_t prefix(const uint8_t *d,size_t n,size_t i){
    while(i+4<n){
        if(!d[i]&&!d[i+1]&&!d[i+2]&&d[i+3]==1)return i;
        i++;
    }
    return n;
}
int main(int argc,char **argv){
    CHECK(argc==3||argc==4);
    int h=!strcmp(argv[1],"hevc");
    CHECK(h||!strcmp(argv[1],"avc"));
    FILE *f=fopen(argv[2],"rb");CHECK(f);
    uint8_t *blocks[COUNT];
    uint32_t sizes[COUNT];
    size_t total=0;
    for(int i=0;i<COUNT;i++){
        CHECK(fread(&sizes[i],4,1,f)==1&&sizes[i]>0&&sizes[i]<=MAX_BYTES);
        total+=sizes[i];CHECK(total<128u*1024*1024);
        blocks[i]=malloc(sizes[i]);CHECK(blocks[i]);
        CHECK(fread(blocks[i],1,sizes[i],f)==sizes[i]);
    }
    fclose(f);
    uint8_t *d=blocks[0];
    size_t n=sizes[0];
    size_t v=prefix(d,n,0),s=0,p=0,end=0;
    if(v<n)v=prefix(d,n,v+4);
    CHECK(v+6<n);
    s=h?prefix(d,n,v+4):v;
    p=prefix(d,n,s+4);
    end=prefix(d,n,p+4);
    CHECK(s+6<p && p+6<end && end<n);
    CHECK((h&&d[v+4]==64&&d[s+4]==66&&d[p+4]==68)||(!h&&d[s+4]==103&&d[p+4]==104));
    const char *name=h?"c2.qti.hevc.decoder":"c2.qti.avc.decoder";
    AMediaCodec *dec=AMediaCodec_createCodecByName(name);CHECK(dec);
    AImageReader *sink=NULL;
    ANativeWindow *window=NULL;
    CHECK(AImageReader_newWithUsage(3840,2016,AIMAGE_FORMAT_PRIVATE,
        AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE,4,&sink)==AMEDIA_OK);
    CHECK(AImageReader_getWindow(sink,&window)==AMEDIA_OK);
    AMediaFormat *fmt=AMediaFormat_new();
    AMediaFormat_setString(fmt,"mime",h?"video/hevc":"video/avc");
    AMediaFormat_setInt32(fmt,"width",3840);
    AMediaFormat_setInt32(fmt,"height",2016);
    AMediaFormat_setInt32(fmt,"max-input-size",MAX_BYTES);
    AMediaFormat_setInt32(fmt,"priority",0);
    AMediaFormat_setInt32(fmt,"frame-rate",FPS);
    AMediaFormat_setInt32(fmt,"operating-rate",FPS);
    AMediaFormat_setBuffer(fmt,"csd-0",d+v,(h?end:p)-v);
    if(!h)AMediaFormat_setBuffer(fmt,"csd-1",d+p,end-p);
    CHECK(AMediaCodec_configure(dec,fmt,window,NULL,0)==AMEDIA_OK);
    AMediaFormat_delete(fmt);
    CHECK(AMediaCodec_start(dec)==AMEDIA_OK);
    int sent=0,got=0,peak=0,eos=0,valid_size=0;
    uint64_t begin=now_us(),at[COUNT],dt[COUNT];
    while(got<COUNT && now_us()-begin<11500000){
        if(!eos&&(sent==COUNT||argc==4||now_us()>=begin+(uint64_t)sent*1000000/FPS)){
            ssize_t index=AMediaCodec_dequeueInputBuffer(dec,0);
            if(index>=0){
                if(sent==COUNT){
                    CHECK(AMediaCodec_queueInputBuffer(dec,index,0,0,0,AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM)==AMEDIA_OK);
                    eos=1;
                }else{
                    size_t cap=0;
                    uint8_t *data=AMediaCodec_getInputBuffer(dec,index,&cap);
                    CHECK(data&&cap>=sizes[sent]);
                    memcpy(data,blocks[sent],sizes[sent]);
                    at[sent]=now_us();
                    CHECK(AMediaCodec_queueInputBuffer(dec,index,0,sizes[sent],(sent+1)*10000,0)==AMEDIA_OK);
                    sent++;
                }
            }
        }
        AMediaCodecBufferInfo info={0};
        ssize_t out=AMediaCodec_dequeueOutputBuffer(dec,&info,500);
        if(out>=0){
            if(info.flags&AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM && !info.size)break;
            CHECK(info.presentationTimeUs==(got+1)*10000 && got<sent);
            dt[got]=now_us()-at[got];
            got++;
            // Queue to the surface and drain it without showing any UI.
            CHECK(AMediaCodec_releaseOutputBuffer(dec,out,1)==AMEDIA_OK);
            AImage *image=NULL;
            if(AImageReader_acquireLatestImage(sink,&image)==AMEDIA_OK)AImage_delete(image);
        }else if(out==AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED){
            AMediaFormat *format=AMediaCodec_getOutputFormat(dec);
            int32_t w=0,y=0;
            CHECK(AMediaFormat_getInt32(format,"width",&w));
            CHECK(AMediaFormat_getInt32(format,"height",&y));
            valid_size=w>=3840&&y>=2016;
            AMediaFormat_delete(format);
        }
        if(sent-got>peak)peak=sent-got;
    }
    double seconds=(now_us()-begin)*1e-6;
    AMediaCodec_stop(dec);
    AMediaCodec_delete(dec);
    AImageReader_delete(sink);
    for(int i=0;i<COUNT;i++)free(blocks[i]);
    fprintf(stdout,"%s sent=%d received=%d %.1f fps in %.3f s, peak pending=%d\n",name,sent,got,got/seconds,seconds,peak);
    CHECK(valid_size&&got==COUNT);
    qsort(dt+12,COUNT-12,sizeof(*dt),compare);
    printf("decoder queue to output p50=%.2f ms p95=%.2f ms, timestamps OK\n",
        dt[12+(COUNT-12)/2]*0.001,dt[12+(COUNT-12)*95/100]*0.001);
    return 0;
}
