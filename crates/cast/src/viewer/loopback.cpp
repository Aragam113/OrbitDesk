// Windows SDK boundary. The capture object and its COM references are used
// exclusively by one MTA worker. Activation can complete after a timed-out
// request, so the completion object owns its own event and result.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <audioclientactivationparams.h>
#include <wrl.h>
#include <memory>
#include <new>
#include <cstdint>
#include <cstring>
using Microsoft::WRL::ComPtr;

namespace {
struct Event {
    HANDLE value = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    ~Event(){ if(value) CloseHandle(value); }
};
class Activation final : public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,
    IActivateAudioInterfaceCompletionHandler, Microsoft::WRL::FtmBase> {
public:
    Event done;
    HRESULT result = E_PENDING;
    ComPtr<IAudioClient> client;
    STDMETHOD(ActivateCompleted)(IActivateAudioInterfaceAsyncOperation* op) override {
        ComPtr<IUnknown> obj;
        HRESULT status=E_FAIL;
        HRESULT hr=op->GetActivateResult(&status,&obj);
        if(SUCCEEDED(hr))hr=status;
        if(SUCCEEDED(hr))hr=obj ? obj.As(&client) : E_NOINTERFACE;
        result=hr;
        SetEvent(done.value);
        return S_OK;
    }
};
class Loopback final {
    HRESULT apartment=CoInitializeEx(nullptr,COINIT_MULTITHREADED);
    Event samples;
    ComPtr<IAudioClient> client;
    ComPtr<IAudioCaptureClient> source;
    bool started=false;
public:
    ~Loopback(){
        if(started)client->Stop();
        source.Reset();
        client.Reset();
        if(SUCCEEDED(apartment))CoUninitialize();
    }
    HRESULT open(bool selfTest){
        if(FAILED(apartment))return apartment;
        if(!samples.value)return E_OUTOFMEMORY;
        auto callback=Microsoft::WRL::Make<Activation>();
        if(!callback||!callback->done.value)return E_OUTOFMEMORY;
        AUDIOCLIENT_ACTIVATION_PARAMS a={};
        a.ActivationType=AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
        // Never allow the caller to choose an arbitrary PID. Only this process
        // is excluded. The isolated test uses its own render session instead.
        a.ProcessLoopbackParams.TargetProcessId=GetCurrentProcessId();
        a.ProcessLoopbackParams.ProcessLoopbackMode=selfTest
            ? PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
            : PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE;
        PROPVARIANT request={};
        request.vt=VT_BLOB;
        request.blob.cbSize=sizeof(a);
        request.blob.pBlobData=reinterpret_cast<BYTE*>(&a);
        ComPtr<IActivateAudioInterfaceAsyncOperation> job;
        HRESULT hr=ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            __uuidof(IAudioClient),&request,callback.Get(),&job);
        if(FAILED(hr))return hr;
        if(WaitForSingleObject(callback->done.value,4000)!=WAIT_OBJECT_0)return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
        if(FAILED(callback->result))return callback->result;
        client=callback->client;
        WAVEFORMATEX target={};
        target.wFormatTag=WAVE_FORMAT_PCM;
        target.nChannels=2;
        target.nSamplesPerSec=48000;
        target.wBitsPerSample=16;
        target.nBlockAlign=4;
        target.nAvgBytesPerSec=target.nSamplesPerSec*target.nBlockAlign;
        DWORD flags=AUDCLNT_STREAMFLAGS_LOOPBACK|AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            |AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM|AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        hr=client->Initialize(AUDCLNT_SHAREMODE_SHARED,flags,0,0,&target,nullptr);
        if(FAILED(hr))return hr;
        hr=client->SetEventHandle(samples.value);
        if(FAILED(hr))return hr;
        return client->GetService(IID_PPV_ARGS(&source));
    }
    HRESULT next(uint8_t* out,uint32_t capacity,uint32_t* bytes){
        *bytes=0;
        if(!started){
            HRESULT hr=client->Start();
            if(FAILED(hr))return hr;
            started=true;
        }
        UINT32 n=0;
        HRESULT hr=source->GetNextPacketSize(&n);
        if(FAILED(hr))return hr;
        if(!n){
            DWORD wait=WaitForSingleObject(samples.value,25);
            if(wait==WAIT_TIMEOUT)return S_OK;
            if(wait!=WAIT_OBJECT_0)return E_FAIL;
        }
        BYTE* ptr=nullptr;
        DWORD flags=0;
        hr=source->GetBuffer(&ptr,&n,&flags,nullptr,nullptr);
        if(hr==AUDCLNT_S_BUFFER_EMPTY)return S_OK;
        if(FAILED(hr))return hr;
        if(n>capacity/4){source->ReleaseBuffer(n);return HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);}
        *bytes=n*4;
        if(!ptr||(flags&AUDCLNT_BUFFERFLAGS_SILENT))std::memset(out,0,*bytes);
        else std::memcpy(out,ptr,*bytes);
        return source->ReleaseBuffer(n);
    }
};
}
extern "C" HRESULT orbit_pc_open(uint32_t selfTest,void** out) noexcept{
    *out=nullptr;
    auto stream=std::unique_ptr<Loopback>(new(std::nothrow) Loopback());
    if(!stream)return E_OUTOFMEMORY;
    HRESULT hr=stream->open(selfTest!=0);
    if(SUCCEEDED(hr))*out=stream.release();
    return hr;
}
extern "C" HRESULT orbit_pc_read(void* stream,uint8_t* out,uint32_t capacity,uint32_t* bytes) noexcept{
    return static_cast<Loopback*>(stream)->next(out,capacity,bytes);
}
extern "C" void orbit_pc_close(void* stream) noexcept{
    delete static_cast<Loopback*>(stream);
}
