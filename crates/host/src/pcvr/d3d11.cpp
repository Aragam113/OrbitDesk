// Narrow DXGI/NVENC bridge. No file, network, window-capture or runtime hooks.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <dxgi.h>
#include <wrl/client.h>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <new>
#include <vector>
#include <algorithm>
#include <nvEncodeAPI.h>
using Microsoft::WRL::ComPtr;

// Synchronous callback, borrowed pointer only valid between Lock/Unlock.
using PacketFn = bool (*)(void*,const uint8_t*,uint32_t);
namespace {
struct GPU {
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11Texture2D> input;
    ComPtr<ID3D11Texture2D> test,card;
    struct Buffer{
        uint64_t handle=0;
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<IDXGIKeyedMutex> mutex;
        D3D11_TEXTURE2D_DESC desc{};
    };
    Buffer ring[6];
    unsigned next=0;
    HMODULE dll=nullptr;
    NV_ENCODE_API_FUNCTION_LIST nv{};
    void* session=nullptr;
    NV_ENC_REGISTERED_PTR registered=nullptr;
    NV_ENC_OUTPUT_PTR output=nullptr;
    NV_ENC_BUFFER_FORMAT format=NV_ENC_BUFFER_FORMAT_UNDEFINED;
    NV_ENC_CONFIG config{};
    NV_ENC_INITIALIZE_PARAMS init{};
    uint32_t width=0,height=0,fps=0,vbvPercent=200;
    uint64_t ticks=0;
    char error[512]={};
    ~GPU(){
        if(session){
            if(output)nv.nvEncDestroyBitstreamBuffer(session,output);
            if(registered)nv.nvEncUnregisterResource(session,registered);
            nv.nvEncDestroyEncoder(session);
        }
        if(dll)FreeLibrary(dll);
    }
    bool dx(HRESULT hr,const char* stage){
        if(SUCCEEDED(hr))return true;
        snprintf(error,sizeof(error),"%s: HRESULT 0x%08lX",stage,static_cast<unsigned long>(hr));
        return false;
    }
    bool enc(NVENCSTATUS status,const char* stage){
        if(status==NV_ENC_SUCCESS)return true;
        const char* text=(session&&nv.nvEncGetLastErrorString)?nv.nvEncGetLastErrorString(session):nullptr;
        snprintf(error,sizeof(error),"NVENC %s: %d %s",stage,int(status),text?text:"");
        return false;
    }
    bool start(uint32_t w,uint32_t h,uint32_t hz,uint32_t rate,bool hevc,uint32_t profile,bool aq,uint32_t vbv,uint32_t multipass){
        width=w;height=h;fps=hz;vbvPercent=std::clamp(vbv,100u,300u);
        ComPtr<IDXGIFactory1> factory;
        if(!dx(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"CreateDXGIFactory1"))return false;
        for(UINT n=0;;n++){
            ComPtr<IDXGIAdapter1> adapter;
            if(factory->EnumAdapters1(n,&adapter)!=S_OK)break;
            DXGI_ADAPTER_DESC1 desc{};
            if(FAILED(adapter->GetDesc1(&desc))||desc.VendorId!=0x10de||(desc.Flags&DXGI_ADAPTER_FLAG_SOFTWARE))continue;
            if(SUCCEEDED(D3D11CreateDevice(adapter.Get(),D3D_DRIVER_TYPE_UNKNOWN,nullptr,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,nullptr,0,D3D11_SDK_VERSION,&device,nullptr,&context)))break;
        }
        if(!device){snprintf(error,sizeof(error),"No NVIDIA Direct3D 11 adapter");return false;}
        dll=LoadLibraryExW(L"nvEncodeAPI64.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
        if(!dll){snprintf(error,sizeof(error),"Missing NVIDIA nvEncodeAPI64.dll");return false;}
        auto create=reinterpret_cast<decltype(&NvEncodeAPICreateInstance)>(GetProcAddress(dll,"NvEncodeAPICreateInstance"));
        if(!create){snprintf(error,sizeof(error),"Missing NvEncodeAPICreateInstance");return false;}
        nv.version=NV_ENCODE_API_FUNCTION_LIST_VER;
        if(!enc(create(&nv),"create API 12.2"))return false;
        NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open{};
        open.version=NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open.apiVersion=NVENCAPI_VERSION;
        open.device=device.Get();
        open.deviceType=NV_ENC_DEVICE_TYPE_DIRECTX;
        if(!enc(nv.nvEncOpenEncodeSessionEx(&open,&session),"open session"))return false;
        NV_ENC_PRESET_CONFIG preset{};
        preset.version=NV_ENC_PRESET_CONFIG_VER;
        preset.presetCfg.version=NV_ENC_CONFIG_VER;
        const auto codec=hevc?NV_ENC_CODEC_HEVC_GUID:NV_ENC_CODEC_H264_GUID;
        const auto quality=profile==2?NV_ENC_PRESET_P2_GUID:profile==3?NV_ENC_PRESET_P3_GUID:NV_ENC_PRESET_P4_GUID;
        if(!enc(nv.nvEncGetEncodePresetConfigEx(session,codec,quality,
                NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,&preset),"low latency preset"))return false;
        config=preset.presetCfg;
        config.version=NV_ENC_CONFIG_VER;
        config.profileGUID=hevc?NV_ENC_HEVC_PROFILE_MAIN_GUID:NV_ENC_H264_PROFILE_HIGH_GUID;
        config.gopLength=hz*2;
        config.frameIntervalP=1;
        auto& rc=config.rcParams;
        rc.rateControlMode=NV_ENC_PARAMS_RC_CBR;
        setRate(rc,rate,hz);
        rc.enableAQ=aq?1:0;
        rc.aqStrength=aq?6:0;
        rc.enableLookahead=0;
        rc.lookaheadDepth=0;
        rc.multiPass=multipass==1?NV_ENC_TWO_PASS_QUARTER_RESOLUTION:
                     multipass==2?NV_ENC_TWO_PASS_FULL_RESOLUTION:NV_ENC_MULTI_PASS_DISABLED;
        rc.zeroReorderDelay=1;
        rc.enableTemporalAQ=0;
        if(hevc){
            auto& h265=config.encodeCodecConfig.hevcConfig;
            h265.level=NV_ENC_LEVEL_HEVC_52;
            h265.tier=NV_ENC_TIER_HEVC_HIGH;
            h265.idrPeriod=config.gopLength;
            h265.chromaFormatIDC=1;
            h265.repeatSPSPPS=1;
            h265.outputAUD=1;
            h265.maxNumRefFramesInDPB=1;
            h265.enableFillerDataInsertion=0;
        }else{
            auto& avc=config.encodeCodecConfig.h264Config;
            avc.idrPeriod=config.gopLength;
            avc.chromaFormatIDC=1;
            avc.repeatSPSPPS=1;
            avc.outputAUD=1;
            avc.maxNumRefFrames=1;
            avc.enableFillerDataInsertion=0;
        }
        init.version=NV_ENC_INITIALIZE_PARAMS_VER;
        init.encodeGUID=codec;
        init.presetGUID=quality;
        init.tuningInfo=NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        init.encodeWidth=init.darWidth=init.maxEncodeWidth=w;
        init.encodeHeight=init.darHeight=init.maxEncodeHeight=h;
        init.frameRateNum=hz;
        init.frameRateDen=1;
        init.enablePTD=1;
        init.enableEncodeAsync=0;
        init.encodeConfig=&config;
        if(!enc(nv.nvEncInitializeEncoder(session,&init),hevc?"initialize HEVC":"initialize H.264"))return false;
        NV_ENC_CREATE_BITSTREAM_BUFFER bs{};
        bs.version=NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        if(!enc(nv.nvEncCreateBitstreamBuffer(session,&bs),"bitstream"))return false;
        output=bs.bitstreamBuffer;
        return true;
    }
    void setRate(NV_ENC_RC_PARAMS& rc,uint32_t rate,uint32_t hz){
        rc.averageBitRate=rc.maxBitRate=rate;
        rc.vbvBufferSize=static_cast<uint32_t>(uint64_t(vbvPercent)*rate/(100*hz));
        rc.vbvInitialDelay=rate/hz;
    }
    bool bitrate(uint32_t rate){
        if(!nv.nvEncReconfigureEncoder||!session||rate<20000000||rate>300000000)return false;
        if(rate==config.rcParams.averageBitRate)return true;
        // Reconfigure only rate control, between unmapped pictures. Keep
        // the DPB, picture index and original configuration alive on error.
        NV_ENC_CONFIG candidate=config;
        setRate(candidate.rcParams,rate,fps);
        NV_ENC_RECONFIGURE_PARAMS change{};
        change.version=NV_ENC_RECONFIGURE_PARAMS_VER;
        change.reInitEncodeParams=init;
        change.reInitEncodeParams.encodeConfig=&candidate;
        if(!enc(nv.nvEncReconfigureEncoder(session,&change),"bitrate"))return false;
        config=candidate;
        return true;
    }
    bool allocate(DXGI_FORMAT source){
        DXGI_FORMAT fmt;
        switch(source){
        case DXGI_FORMAT_B8G8R8A8_UNORM:case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB:case DXGI_FORMAT_B8G8R8A8_TYPELESS:
            fmt=DXGI_FORMAT_B8G8R8A8_UNORM;format=NV_ENC_BUFFER_FORMAT_ARGB;break;
        case DXGI_FORMAT_R8G8B8A8_UNORM:case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB:case DXGI_FORMAT_R8G8B8A8_TYPELESS:
            fmt=DXGI_FORMAT_R8G8B8A8_UNORM;format=NV_ENC_BUFFER_FORMAT_ABGR;break;
        default:snprintf(error,sizeof(error),"SteamVR DXGI format %d",int(source));return false;
        }
        D3D11_TEXTURE2D_DESC d{};
        d.Width=width;d.Height=height;d.Format=fmt;
        d.SampleDesc.Count=d.MipLevels=d.ArraySize=1;
        d.Usage=D3D11_USAGE_DEFAULT;
        d.BindFlags=D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
        if(!dx(device->CreateTexture2D(&d,nullptr,&input),"CreateTexture2D"))return false;
        NV_ENC_REGISTER_RESOURCE reg{};
        reg.version=NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType=NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
        reg.width=width; reg.height=height;
        reg.resourceToRegister=input.Get();
        reg.bufferFormat=format;
        reg.bufferUsage=NV_ENC_INPUT_IMAGE;
        if(!enc(nv.nvEncRegisterResource(session,&reg),"register D3D11"))return false;
        registered=reg.registeredResource;
        return true;
    }
    bool copy(uint64_t handle){
        Buffer* b=nullptr;
        for(auto& slot:ring)if(slot.handle==handle && slot.texture){b=&slot;break;}
        if(!b){
            b=&ring[next++%6];
            *b=Buffer{};
            HANDLE token=reinterpret_cast<HANDLE>(static_cast<uintptr_t>(handle));
            if(!dx(device->OpenSharedResource(token,IID_PPV_ARGS(&b->texture)),"OpenSharedResource"))return false;
            b->texture->GetDesc(&b->desc);
            const auto& d=b->desc;
            if(d.Width!=width||d.Height!=height||d.SampleDesc.Count!=1||d.MipLevels!=1||d.ArraySize!=1){
                snprintf(error,sizeof(error),"SteamVR texture %ux%u format %d mips %u array %u samples %u",
                    d.Width,d.Height,int(d.Format),d.MipLevels,d.ArraySize,d.SampleDesc.Count);return false;
            }
            if(d.MiscFlags&D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX){
                if(!dx(b->texture.As(&b->mutex),"IDXGIKeyedMutex"))return false;
            }
            if(!input && !allocate(d.Format))return false;
            D3D11_TEXTURE2D_DESC dst{};
            input->GetDesc(&dst);
            const bool sourceBGRA=d.Format==DXGI_FORMAT_B8G8R8A8_UNORM||d.Format==DXGI_FORMAT_B8G8R8A8_UNORM_SRGB||d.Format==DXGI_FORMAT_B8G8R8A8_TYPELESS;
            const bool sourceRGBA=d.Format==DXGI_FORMAT_R8G8B8A8_UNORM||d.Format==DXGI_FORMAT_R8G8B8A8_UNORM_SRGB||d.Format==DXGI_FORMAT_R8G8B8A8_TYPELESS;
            if((dst.Format==DXGI_FORMAT_B8G8R8A8_UNORM&&!sourceBGRA)||(dst.Format==DXGI_FORMAT_R8G8B8A8_UNORM&&!sourceRGBA)){
                snprintf(error,sizeof(error),"SteamVR changed pixel format to %d",int(d.Format));return false;
            }
            b->handle=handle;
        }
        if(b->mutex && b->mutex->AcquireSync(0,3)!=S_OK){
            snprintf(error,sizeof(error),"DXGI texture busy");return false;
        }
        context->CopyResource(input.Get(),b->texture.Get());
        context->Flush();
        if(b->mutex&&!dx(b->mutex->ReleaseSync(0),"ReleaseSync"))return false;
        return true;
    }
    uint32_t encode(bool force,void* contextPtr,PacketFn copy,uint32_t cap,bool* key){
        if(!registered)return 0;
        NV_ENC_MAP_INPUT_RESOURCE mapped{};
        mapped.version=NV_ENC_MAP_INPUT_RESOURCE_VER;
        mapped.registeredResource=registered;
        if(!enc(nv.nvEncMapInputResource(session,&mapped),"map texture"))return 0;
        NV_ENC_PIC_PARAMS pic{};
        pic.version=NV_ENC_PIC_PARAMS_VER;
        pic.inputWidth=width;pic.inputHeight=height;
        pic.inputBuffer=mapped.mappedResource;
        pic.bufferFmt=mapped.mappedBufferFmt;
        pic.outputBitstream=output;
        pic.pictureStruct=NV_ENC_PIC_STRUCT_FRAME;
        pic.inputTimeStamp=ticks++;
        pic.inputDuration=1;
        if(force)pic.encodePicFlags=NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
        uint32_t bytes=0;
        if(enc(nv.nvEncEncodePicture(session,&pic),"encode")){
            NV_ENC_LOCK_BITSTREAM lock{};
            lock.version=NV_ENC_LOCK_BITSTREAM_VER;
            lock.outputBitstream=output;
            if(enc(nv.nvEncLockBitstream(session,&lock),"read bitstream")){
                *key=lock.pictureType==NV_ENC_PIC_TYPE_IDR;
                if(lock.bitstreamSizeInBytes>0&&lock.bitstreamSizeInBytes<=cap){
                    bytes=lock.bitstreamSizeInBytes;
                    if(!copy(contextPtr,static_cast<const uint8_t*>(lock.bitstreamBufferPtr),bytes)){
                        bytes=0;
                        snprintf(error,sizeof(error),"cannot allocate frame");
                    }
                }else{snprintf(error,sizeof(error),"video packet %u (limit %u)",lock.bitstreamSizeInBytes,cap);}
                if(!enc(nv.nvEncUnlockBitstream(session,output),"unlock"))bytes=0;
            }
        }
        if(!enc(nv.nvEncUnmapInputResource(session,mapped.mappedResource),"unmap texture"))bytes=0;
        return bytes;
    }
    // Deterministic detail and parallax. Only the opt-in lab test calls
    // this. Copy from an immutable board, outside the capture path.
    bool movePattern(uint32_t frame){
        if(!test)return false;
        try{
            if(!card){
                D3D11_TEXTURE2D_DESC d{};test->GetDesc(&d);
                d.Width+=512; d.Height+=256;
                d.MiscFlags=0;
                d.BindFlags=D3D11_BIND_SHADER_RESOURCE;
                d.Usage=D3D11_USAGE_IMMUTABLE;
                std::vector<uint32_t> data(d.Width*d.Height);
                for(unsigned y=0;y<d.Height;y++)for(unsigned x=0;x<d.Width;x++){
                    const unsigned wood=(x*17u+y*41u+(x*y/64u))&63u;
                    const unsigned cell=((x/11u)^(y/15u))*19u;
                    unsigned n=38u+wood+(cell&95u);
                    if((x%64u)<2u||(y%48u)<2u)n=228u;
                    if((x%13u)<2u&&(y%11u)<9u)n=15u;
                    data[y*d.Width+x]=0xff000000u|(0x10101u*n);
                }
                D3D11_SUBRESOURCE_DATA pixels{data.data(),d.Width*4,0};
                if(!dx(device->CreateTexture2D(&d,&pixels,&card),"motion test"))return false;
            }
            const unsigned band=height/12u;
            for(unsigned k=0;k<12;k++){
                const unsigned x=((13+k*2)*frame)%512;
                const unsigned y=((2+k)*frame)%256+k*band;
                D3D11_BOX src{x,y,0,x+width,y+band,1};
                context->CopySubresourceRegion(test.Get(),0,0,k*band,0,card.Get(),0,&src);
            }
            context->Flush();
            return true;
        }catch(...){return false;}
    }
    // A real shared DXGI surface, independent of SteamVR and the user's desktop.
    uint64_t pattern(){
        try{
            std::vector<uint32_t> data(width*height);
            for(unsigned y=0;y<height;y++)for(unsigned x=0;x<width;x++)
                data[y*width+x]=x<width/2?0xffff0000u:0xff0000ffu;
            D3D11_TEXTURE2D_DESC d{};
            d.Width=width;d.Height=height;d.Format=DXGI_FORMAT_B8G8R8A8_UNORM;
            d.SampleDesc.Count=d.MipLevels=d.ArraySize=1;
            d.Usage=D3D11_USAGE_DEFAULT;d.MiscFlags=D3D11_RESOURCE_MISC_SHARED;
            d.BindFlags=D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;
            D3D11_SUBRESOURCE_DATA pixels{data.data(),width*4,0};
            if(!dx(device->CreateTexture2D(&d,&pixels,&test),"create test card"))return 0;
            context->Flush();
            ComPtr<IDXGIResource> dxgi;
            HANDLE shared=nullptr;
            if(!dx(test.As(&dxgi),"test IDXGIResource")||!dx(dxgi->GetSharedHandle(&shared),"test shared handle"))return 0;
            return reinterpret_cast<uint64_t>(shared);
        }catch(...){return 0;}
    }
};
}
extern "C" GPU* od_gpu_start(uint32_t w,uint32_t h,uint32_t hz,uint32_t rate,bool hevc,uint32_t profile,bool aq,uint32_t vbv,uint32_t multipass,char* err,uint32_t size){
    GPU* gpu=new(std::nothrow) GPU{};
    if(gpu&&gpu->start(w,h,hz,rate,hevc,profile,aq,vbv,multipass))return gpu;
    if(err&&size)snprintf(err,size,"%s",gpu?gpu->error:"allocation");
    delete gpu; return nullptr;
}
extern "C" void od_gpu_drop(GPU* gpu){delete gpu;}
extern "C" const char* od_gpu_error(GPU* gpu){return gpu->error;}
extern "C" bool od_gpu_rate(GPU* gpu,uint32_t rate){return gpu->bitrate(rate);}
extern "C" bool od_gpu_copy(GPU* gpu,uint64_t handle){return gpu->copy(handle);}
extern "C" uint32_t od_gpu_encode(GPU* gpu,bool force,void* contextPtr,PacketFn copy,uint32_t cap,bool* key){return gpu->encode(force,contextPtr,copy,cap,key);}
extern "C" bool od_gpu_motion(GPU* gpu,uint32_t frame){return gpu->movePattern(frame);}
extern "C" uint64_t od_gpu_pattern(GPU* gpu){return gpu->pattern();}
