// Valve's ABI uses C++ multiple inheritance. Keep the vtables here, the
// transport, lifetime of the IPC mapping and scanout timing in Rust.
#include <cstdint>
#include <cstddef>
#include <cstring>
#include <atomic>
#include <chrono>
#include <openvr_driver.h>

namespace {
using namespace vr;
struct Pose { float position[3], rotation[4], velocity[3], angular[3]; };
struct Hand { Pose pose; uint32_t buttons; float trigger,squeeze,stick[2]; };
struct PackedHand { int16_t joints[25][7]; int16_t anchor[7]; };
struct Tracking { uint32_t seq; float ipd, fov[2][4]; Pose head; Hand hands[2]; PackedHand fingers[2]; };
static_assert(sizeof(Tracking)==964 && sizeof(Hand)==72 && sizeof(Pose)==52);

struct HandFrame {
    Pose anchor;
    VRBoneTransform_t bones[31];
    HmdMatrix34_t tip,grip;
    uint32_t pointing;
};
static_assert(sizeof(HandFrame)==1144 && offsetof(HandFrame,bones)==52 && offsetof(HandFrame,tip)==1044);
extern "C" {
bool od_hand_frame(const Tracking*,uint32_t,HandFrame*);
bool od_connect(Tracking*,uint32_t*,uint32_t*,uint32_t*);
static_assert(sizeof(VRBoneTransform_t)==32 && offsetof(VRBoneTransform_t,orientation)==16);
bool od_bones(const Tracking*,uint32_t,VRBoneTransform_t*);
void od_close();
void od_active(bool);
void od_submitted(const Tracking*);
bool od_sample(Tracking*);
uint32_t od_input_sample(Tracking*,uint32_t*);
void od_confirm(const Tracking*,uint32_t,uint32_t,uint32_t);
void od_haptic(uint32_t,float,float,float);
bool od_present(uint64_t);
bool od_vsync(float*,uint64_t*);
void od_wait();
}

void logLine(const char* line){if(auto* l=VRDriverLog())l->Log(line);}
DriverPose_t convert(const Pose& p,bool connected,bool tracked){
    DriverPose_t d{};
    d.qWorldFromDriverRotation.w=d.qDriverFromHeadRotation.w=1.0;
    d.deviceIsConnected=connected;
    d.poseIsValid=tracked;
    d.result=tracked ? TrackingResult_Running_OK : TrackingResult_Running_OutOfRange;
    d.qRotation.w=1.0;
    if(tracked){
        for(int i=0;i<3;i++){
            d.vecPosition[i]=p.position[i];
            d.vecVelocity[i]=p.velocity[i];
            d.vecAngularVelocity[i]=p.angular[i];
        }
        d.qRotation={p.rotation[3],p.rotation[0],p.rotation[1],p.rotation[2]};
    }
    return d;
}

// Quest supplies a pose for predictedDisplayTime. The video layer that
// reaches the headset is tagged with that same pose and OpenXR performs its
// final timewarp. Allowing an additional SteamVR extrapolation here makes the
// rendered camera lead the metadata by ~2 frames when turning. Keep 6DoF
// position and rotation intact, and preserve controller velocity for games.
DriverPose_t headsetPose(const Tracking& t,bool valid){
    auto d=convert(t.head,valid,valid);
    for(auto& n:d.vecVelocity)n=0;
    for(auto& n:d.vecAngularVelocity)n=0;
    return d;
}

class Device : public ITrackedDeviceServerDriver {
protected:
    std::atomic<uint32_t> index{k_unTrackedDeviceIndexInvalid};
    PropertyContainerHandle_t props=0;
    void common(const char* model,const char* serial,const char* registered,const char* render){
        auto* p=VRProperties();
        p->SetStringProperty(props,Prop_TrackingSystemName_String,"orbitdesk");
        p->SetStringProperty(props,Prop_ManufacturerName_String,"OrbitDesk");
        p->SetStringProperty(props,Prop_DriverVersion_String,"0.5.4");
        p->SetStringProperty(props,Prop_ModelNumber_String,model);
        p->SetStringProperty(props,Prop_SerialNumber_String,serial);
        p->SetStringProperty(props,Prop_RegisteredDeviceType_String,registered);
        p->SetStringProperty(props,Prop_RenderModelName_String,render);
        p->SetBoolProperty(props,Prop_DeviceIsWireless_Bool,true);
        p->SetBoolProperty(props,Prop_WillDriftInYaw_Bool,false);
    }
    void submit(const DriverPose_t& pose){
        const auto id=index.load();
        if(id!=k_unTrackedDeviceIndexInvalid)
            VRServerDriverHost()->TrackedDevicePoseUpdated(id,pose,sizeof(pose));
    }
public:
    void Deactivate() override {index.store(k_unTrackedDeviceIndexInvalid);}
    void EnterStandby() override {}
    void* GetComponent(const char*) override {return nullptr;}
    void DebugRequest(const char*,char* response,uint32_t len) override{if(response&&len) *response=0;}
};
class Headset final: public Device,public IVRDisplayComponent,public IVRVirtualDisplay {
    VRInputComponentHandle_t proximity=0;
    std::atomic<bool> first{true};
    // Keep the pose stable from one virtual scanout until Present. RunFrame
    // and the compositor callbacks can be scheduled independently.
    std::atomic<int64_t> scanoutMs{0};
    static int64_t nowMs(){
        return std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now().time_since_epoch()).count();
    }
    void submitHead(const Tracking& t,bool valid){
        submit(headsetPose(t,valid));
        od_submitted(valid?&t:nullptr);
    }
public:
    Tracking initial{};
    uint32_t width=0,height=0,hz=0;
    EVRInitError Activate(uint32_t id) override{
        props=VRProperties()->TrackedDeviceToPropertyContainer(id);
        common("OrbitDesk Quest","OrbitDesk-HMD","orbitdesk/quest","generic_hmd");
        auto* p=VRProperties();
        p->SetBoolProperty(props,Prop_HasDisplayComponent_Bool,true);
        p->SetBoolProperty(props,Prop_HasVirtualDisplayComponent_Bool,true);
        p->SetBoolProperty(props,Prop_HasDriverDirectModeComponent_Bool,false);
        p->SetBoolProperty(props,Prop_ReportsTimeSinceVSync_Bool,true);
        p->SetFloatProperty(props,Prop_DisplayFrequency_Float,static_cast<float>(hz));
        p->SetFloatProperty(props,Prop_SecondsFromVsyncToPhotons_Float,0.f);
        p->SetFloatProperty(props,Prop_UserIpdMeters_Float,initial.ipd);
        p->SetFloatProperty(props,Prop_UserHeadToEyeDepthMeters_Float,0.f);
        p->SetUint64Property(props,Prop_CurrentUniverseId_Uint64,0x4F52424954ull);
        p->SetBoolProperty(props,Prop_ContainsProximitySensor_Bool,true);
        p->SetStringProperty(props,Prop_InputProfilePath_String,"{oculus}/input/rift_profile.json");
        VRDriverInput()->CreateBooleanComponent(props,"/proximity",&proximity);
        first=true;scanoutMs=0;
        index.store(id);
        od_active(true);
        logLine("OrbitDesk: HMD activated, virtual display enabled");
        return VRInitError_None;
    }
    void Deactivate() override {Device::Deactivate();od_active(false);}
    void update(const Tracking& t,bool valid){
        if(index.load()==k_unTrackedDeviceIndexInvalid)return;
        // Bootstrap on startup and after standby even if Present is idle.
        if(!valid || nowMs()-scanoutMs.load()>50)submitHead(t,valid);
        if(proximity)VRDriverInput()->UpdateBooleanComponent(proximity,valid,0);
    }
    DriverPose_t GetPose() override{
        Tracking t{};
        bool ok=od_sample(&t);
        return headsetPose(t,ok);
    }
    void* GetComponent(const char* v) override{
        if(v&&strcmp(v,IVRDisplayComponent_Version)==0)return static_cast<IVRDisplayComponent*>(this);
        if(v&&strcmp(v,IVRVirtualDisplay_Version)==0)return static_cast<IVRVirtualDisplay*>(this);
        return nullptr;
    }
    void GetWindowBounds(int32_t* x,int32_t* y,uint32_t* w,uint32_t* h) override{
        *x=0;*y=0;*w=width;*h=height;
    }
    bool IsDisplayOnDesktop() override{return false;}
    bool IsDisplayRealDisplay() override{return false;}
    void GetRecommendedRenderTargetSize(uint32_t* w,uint32_t* h) override{
        *w=width/2;*h=height;
    }
    void GetEyeOutputViewport(EVREye eye,uint32_t* x,uint32_t* y,uint32_t* w,uint32_t* h) override{
        *x=eye==Eye_Right?width/2:0; *y=0; *w=width/2; *h=height;
    }
    void GetProjectionRaw(EVREye eye,float* left,float* right,float* top,float* bottom) override{
        const float* t=initial.fov[eye==Eye_Right?1:0];
        // Despite their names, Valve's two Y outputs are the negative
        // lower tangent, then the positive upper tangent. Reflecting the
        // frustum around Y=0 shifts the optical centre on asymmetric HMDs.
        *left=t[0]; *right=t[1]; *top=t[2]; *bottom=t[3];
    }
    DistortionCoordinates_t ComputeDistortion(EVREye,float u,float v) override{
        return {{u,v},{u,v},{u,v}};
    }
    bool ComputeInverseDistortion(HmdVector2_t* out,EVREye,uint32_t,float u,float v) override{
        if(!out)return false; out->v[0]=u;out->v[1]=v;return true;
    }
    void Present(const PresentInfo_t* p,uint32_t size) override{
        if(!p||size<sizeof(SharedTextureHandle_t)||!p->backbufferTextureHandle)return;
        if(od_present(p->backbufferTextureHandle)&&first.exchange(false))
            logLine("OrbitDesk: first compositor texture presented");
    }
    void WaitForPresent() override{
        od_wait();
        if(index.load()==k_unTrackedDeviceIndexInvalid)return;
        scanoutMs=nowMs();
        Tracking next{};
        const bool ok=od_sample(&next);
        submitHead(next,ok);
    }
    bool GetTimeSinceLastVsync(float* seconds,uint64_t* count) override{return od_vsync(seconds,count);}
};

// The standard SteamVR hand interaction profile is distinct from Touch.
// Only one device per side may be connected. Keep the two device identities
// stable even across intermittent tracking or switching to the other hand.
constexpr auto handProfile="{orbitdesk}/input/hand_profile.json";
constexpr unsigned trackedBit=1u, opticalBit=1024u;
// Same values as orbit_pcvr::ipc::HandStatus.
enum Route:uint32_t { None=0, Physical=1, Optical=2, Emulated=3, Rejected=4 };

class Articulated : public Device {
protected:
    using Handle=VRInputComponentHandle_t;
    const unsigned side;
    Handle skeleton=0;
    bool reported=false,failed=false,wasTracked=false;
    explicit Articulated(unsigned which):side(which){}
    bool initBones(EVRSkeletalTrackingLevel level){
        reported=failed=wasTracked=false;
        skeleton=0;
        auto* in=VRDriverInput();
        if(in->CreateSkeletonComponent(props,
                side?"/input/skeleton/right":"/input/skeleton/left",
                side?"/skeleton/hand/right":"/skeleton/hand/left","/pose/raw",
                level,nullptr,0,&skeleton)!=VRInputError_None){
            skeleton=0;
            logLine("OrbitDesk: skeleton component rejected");
            return false;
        }
        // Some clients read both ranges immediately at device activation.
        VRBoneTransform_t initial[31]{};
        if(!od_bones(nullptr,side,initial))return false;
        return sendBones(initial,false);
    }
    bool sendBones(const VRBoneTransform_t* bones,bool measured){
        auto* in=VRDriverInput();
        const auto a=in->UpdateSkeletonComponent(skeleton,VRSkeletalMotionRange_WithoutController,bones,31);
        const auto b=in->UpdateSkeletonComponent(skeleton,VRSkeletalMotionRange_WithController,bones,31);
        if(a!=VRInputError_None || b!=VRInputError_None){
            if(!failed)logLine("OrbitDesk: skeleton update rejected");
            failed=true;
            return false;
        }
        if(!reported&&measured){
            logLine(side?"OrbitDesk: right optical skeleton accepted":"OrbitDesk: left optical skeleton accepted");
            reported=true;
        }
        return true;
    }
    void role(){
        VRProperties()->SetInt32Property(props,Prop_ControllerRoleHint_Int32,
            side?TrackedControllerRole_RightHand:TrackedControllerRole_LeftHand);
    }
};

class Natural final: public Articulated {
    std::atomic<bool> enabled{true};
    std::atomic<int64_t> graceUntil{0};
    static int64_t millis(){
        return std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now().time_since_epoch()).count();
    }
    Handle pinch[5]{},point=0,system=0,tip=0,grip=0,vibe=0;
public:
    explicit Natural(unsigned which):Articulated(which){}
    const char* serial()const{return side?"OrbitDesk-Hand-Right":"OrbitDesk-Hand-Left";}
    bool ready()const{return index.load()!=k_unTrackedDeviceIndexInvalid && enabled.load();}
    void enable(bool value){ enabled.store(value); }
    EVRInitError Activate(uint32_t id) override{
        props=VRProperties()->TrackedDeviceToPropertyContainer(id);
        common(side?"OrbitDesk Hand Tracker (Right Hand)":"OrbitDesk Hand Tracker (Left Hand)",serial(),
            side?"orbitdesk/hand_right":"orbitdesk/hand_left","{vrlink}/rendermodels/shuttlecock");
        auto* p=VRProperties();
        p->SetStringProperty(props,Prop_ControllerType_String,"orbitdesk_hand");
        p->SetStringProperty(props,Prop_InputProfilePath_String,handProfile);
        p->SetStringProperty(props,Prop_NamedIconPathDeviceReady_String,
            side?"{vrlink}/icons/right_handtracking_ready.png":"{vrlink}/icons/left_handtracking_ready.png");
        p->SetStringProperty(props,Prop_NamedIconPathDeviceOff_String,
            side?"{vrlink}/icons/right_handtracking_off.png":"{vrlink}/icons/left_handtracking_off.png");
        p->SetStringProperty(props,Prop_NamedIconPathDeviceSearching_String,
            side?"{vrlink}/icons/right_handtracking_searching.gif":"{vrlink}/icons/left_handtracking_searching.gif");
        role();
        auto* in=VRDriverInput();
        const char* paths[]={"/input/index_pinch/value","/input/middle_pinch/value",
            "/input/ring_pinch/value","/input/pinky_pinch/value","/input/grip/value"};
        bool ok=true;
        for(int i=0;i<5;i++)ok &= in->CreateScalarComponent(props,paths[i],&pinch[i],
            VRScalarType_Absolute,VRScalarUnits_NormalizedOneSided)==VRInputError_None;
        ok &= in->CreateBooleanComponent(props,"/input/index_point/touch",&point)==VRInputError_None;
        if(!side)ok &= in->CreateBooleanComponent(props,"/input/system/click",&system)==VRInputError_None;
        ok &= in->CreatePoseComponent(props,"/pose/tip",&tip)==VRInputError_None;
        ok &= in->CreatePoseComponent(props,"/pose/grip",&grip)==VRInputError_None;
        ok &= in->CreateHapticComponent(props,"/output/haptic",&vibe)==VRInputError_None;
        if(!ok)logLine("OrbitDesk: hand interaction path rejected");
        if(!initBones(VRSkeletalTracking_Full)||!tip||!grip||!pinch[0])return VRInitError_Driver_Failed;
        index.store(id);
        logLine(side?"OrbitDesk: right native hand ready":"OrbitDesk: left native hand ready");
        return VRInitError_None;
    }
    Route update(const Tracking& t,bool valid){
        if(index.load()==k_unTrackedDeviceIndexInvalid)return None;
        HandFrame frame{};
        const bool measured=valid && enabled.load() && (t.hands[side].buttons&opticalBit);
        const bool tracked=measured && od_hand_frame(&t,side,&frame);
        bool accepted=false;
        auto* in=VRDriverInput();
        if(tracked){
            in->UpdatePoseComponent(tip,&frame.tip,0.);
            in->UpdatePoseComponent(grip,&frame.grip,0.);
            accepted=sendBones(frame.bones,true);
        }
        if(tracked||wasTracked){
            const auto c=tracked?t.hands[side]:Hand{};
            const float scalar[]={c.trigger,c.squeeze,
                (c.buttons&(2u|256u))?1.f:0.f,(c.buttons&4u)?1.f:0.f,c.squeeze};
            for(int i=0;i<5;i++)if(pinch[i])in->UpdateScalarComponent(pinch[i],scalar[i],0.);
            if(point)in->UpdateBooleanComponent(point,tracked && frame.pointing && c.trigger<0.1f,0.);
            if(system)in->UpdateBooleanComponent(system,(c.buttons&8u)!=0,0.);
        }
        // Keep the *role* assigned during brief occlusion, while marking the
        // pose invalid and immediately releasing every control. Never keep
        // a role on pause, hand-off to a real Touch or compatibility switch.
        if(tracked)graceUntil.store(millis()+400);
        else if(!valid || !enabled.load() || (t.hands[side].buttons&trackedBit))graceUntil.store(0);
        const bool connected=tracked||millis()<graceUntil.load();
        submit(convert(frame.anchor,connected,tracked));
        wasTracked=tracked;
        return measured?(accepted?Optical:Rejected):None;
    }
    DriverPose_t GetPose() override{
        Tracking t{};
        HandFrame frame{};
        const bool live=ready()&&od_sample(&t);
        const bool ok=live&&od_hand_frame(&t,side,&frame);
        const bool gap=live&&!(t.hands[side].buttons&trackedBit)&&millis()<graceUntil.load();
        return convert(frame.anchor,ok||gap,ok);
    }
};

class Touch final: public Articulated {
    Handle keys[11]{},axis[4]{},vibe=0;
    const Natural& natural;
    bool selected(const Tracking& t)const{
        const auto flags=t.hands[side].buttons;
        return (flags&trackedBit) && (!(flags&opticalBit)||!natural.ready());
    }
public:
    Touch(unsigned which,const Natural& partner):Articulated(which),natural(partner){}
    const char* serial()const{return side?"OrbitDesk-Right":"OrbitDesk-Left";}
    EVRInitError Activate(uint32_t id) override{
        props=VRProperties()->TrackedDeviceToPropertyContainer(id);
        common(side?"OrbitDesk Touch Right":"OrbitDesk Touch Left",serial(),
            side?"orbitdesk/touch_right":"orbitdesk/touch_left",
            side?"oculus_quest_plus_controller_right":"oculus_quest_plus_controller_left");
        auto* p=VRProperties();
        p->SetStringProperty(props,Prop_ControllerType_String,"oculus_touch");
        p->SetStringProperty(props,Prop_InputProfilePath_String,"{oculus}/input/touch_profile.json");
        role();
        auto* in=VRDriverInput();
        const char* names[]={
            side?"/input/a/click":"/input/x/click",side?"/input/b/click":"/input/y/click",
            "/input/system/click","/input/joystick/click","/input/trigger/touch",
            side?"/input/a/touch":"/input/x/touch",side?"/input/b/touch":"/input/y/touch",
            "/input/joystick/touch","/input/thumbrest/touch","/input/grip/touch","/input/system/touch"
        };
        bool ok=true;
        for(int i=0;i<11;++i){
            if(side&&(i==2||i==10)) continue;
            ok &= (in->CreateBooleanComponent(props,names[i],&keys[i])==VRInputError_None);
        }
        const char* scalars[]={"/input/trigger/value","/input/grip/value","/input/joystick/x","/input/joystick/y"};
        for(int i=0;i<4;i++)ok &= (in->CreateScalarComponent(props,scalars[i],&axis[i],
            VRScalarType_Absolute,i>=2?VRScalarUnits_NormalizedTwoSided:VRScalarUnits_NormalizedOneSided)==VRInputError_None);
        ok &= (in->CreateHapticComponent(props,"/output/haptic",&vibe)==VRInputError_None);
        if(!ok)logLine("OrbitDesk: some controller paths were rejected");
        initBones(VRSkeletalTracking_Estimated);
        index.store(id);
        return VRInitError_None;
    }
    Route update(const Tracking& t,bool valid){
        if(index.load()==k_unTrackedDeviceIndexInvalid)return None;
        const bool tracked=valid&&selected(t);
        bool accepted=false;
        const Hand hand=tracked?t.hands[side]:Hand{};
        submit(convert(hand.pose,tracked,tracked));
        auto* in=VRDriverInput();
        for(int i=0;i<9;i++) if(keys[i]) in->UpdateBooleanComponent(keys[i],(hand.buttons&(2u<<i))!=0,0.);
        if(keys[9])in->UpdateBooleanComponent(keys[9],hand.squeeze>0.04f,0.);
        if(keys[10])in->UpdateBooleanComponent(keys[10],(hand.buttons&8u)!=0,0.);
        const float values[]={hand.trigger,hand.squeeze,hand.stick[0],hand.stick[1]};
        for(int i=0;i<4;i++)if(axis[i])in->UpdateScalarComponent(axis[i],values[i],0.);
        if(skeleton && (tracked||wasTracked)){
            VRBoneTransform_t bones[31]{};
            if(od_bones(tracked?&t:nullptr,side,bones))
                accepted=sendBones(bones,(hand.buttons&opticalBit)!=0);
        }
        wasTracked=tracked;
        if(!tracked)return None;
        return (hand.buttons&opticalBit)?(accepted?Emulated:Rejected):Physical;
    }
    void haptic(const VREvent_HapticVibration_t& event){
        if(index.load()!=k_unTrackedDeviceIndexInvalid && vibe && event.componentHandle==vibe)
            od_haptic(side,event.fDurationSeconds,event.fFrequency,event.fAmplitude);
    }
    DriverPose_t GetPose() override{
        Tracking t{};
        bool ok=od_sample(&t)&&selected(t);
        return convert(t.hands[side].pose,ok,ok);
    }
};

class Provider final:public IServerTrackedDeviceProvider{
    Headset hmd;
    Natural leftHand{0},rightHand{1};
    Touch left{0,leftHand},right{1,rightHand};
    uint32_t previous=0,epoch=0;
    bool lastLive=false;
    bool attached=false;
    std::chrono::steady_clock::time_point nextProbe{};
    bool attach(){
        if(!od_connect(&hmd.initial,&hmd.width,&hmd.height,&hmd.hz))return false;
        auto* host=VRServerDriverHost();
        if(!host->TrackedDeviceAdded("OrbitDesk-HMD",TrackedDeviceClass_HMD,&hmd)){
            logLine("OrbitDesk: HMD rejected by SteamVR");
            od_close();return false;
        }
        if(!host->TrackedDeviceAdded(left.serial(),TrackedDeviceClass_Controller,&left))
            logLine("OrbitDesk: left controller rejected");
        if(!host->TrackedDeviceAdded(right.serial(),TrackedDeviceClass_Controller,&right))
            logLine("OrbitDesk: right controller rejected");
        if(VRResources() && VRResources()->LoadSharedResource(handProfile,nullptr,0)>0){
            if(!host->TrackedDeviceAdded(leftHand.serial(),TrackedDeviceClass_Controller,&leftHand))
                logLine("OrbitDesk: left hand registration failed, using Touch");
            if(!host->TrackedDeviceAdded(rightHand.serial(),TrackedDeviceClass_Controller,&rightHand))
                logLine("OrbitDesk: right hand registration failed, using Touch");
        }else logLine("OrbitDesk: hand interaction profile unavailable, using Touch");
        logLine("OrbitDesk: attached to authenticated PCVR session");
        lastLive=false;
        return true;
    }
public:
    EVRInitError Init(IVRDriverContext* context) override{
        const auto err=InitServerDriverContext(context);
        if(err!=VRInitError_None)return err;
        if(!VRDriverInput()||!VRServerDriverHost()||!VRProperties()){
            Cleanup();return VRInitError_Driver_Failed;
        }
        // Like other wireless drivers, stay available for hot-plug. A dormant
        // provider advertises no HMD, controllers or desktop/display resources.
        attached=attach();
        if(!attached)logLine("OrbitDesk: waiting for an approved PCVR session");
        return VRInitError_None;
    }
    const char* const* GetInterfaceVersions() override{return k_InterfaceVersions;}
    void Cleanup() override{attached=false;od_close();VR_CLEANUP_SERVER_DRIVER_CONTEXT();}
    void RunFrame() override{
        if(!attached){
            const auto now=std::chrono::steady_clock::now();
            if(now<nextProbe)return;
            nextProbe=now+std::chrono::milliseconds(125);
            attached=attach();
            if(!attached)return;
        }
        Tracking t{};
        uint32_t emulate=0;
        const auto generation=od_input_sample(&t,&emulate);
        const bool live=generation!=0;
        if(live!=lastLive || epoch!=generation || (live&&previous!=t.seq)){
            hmd.update(t,live);
            auto route=[&](Touch& touch,Natural& hand) -> Route {
                hand.enable(!emulate);
                const auto button=touch.update(t,live);
                const auto fingers=hand.update(t,live);
                return fingers!=None?fingers:button;
            };
            const auto l=route(left,leftHand);
            const auto r=route(right,rightHand);
            if(live)od_confirm(&t,generation,l,r);
            previous=t.seq; lastLive=live; epoch=generation;
        }
        VREvent_t event{};
        for(int i=0;i<64&&VRServerDriverHost()->PollNextEvent(&event,sizeof(event));i++){
            if(event.eventType==VREvent_Input_HapticVibration){
                left.haptic(event.data.hapticVibration);
                right.haptic(event.data.hapticVibration);
            }
        }
    }
    bool ShouldBlockStandbyMode() override{return false;}
    void EnterStandby() override{}
    void LeaveStandby() override{}
};
Provider provider;
}
extern "C" void* orbit_factory(const char* name,int* code){
    if(name&&strcmp(name,vr::IServerTrackedDeviceProvider_Version)==0){
        if(code)*code=vr::VRInitError_None;
        return static_cast<vr::IServerTrackedDeviceProvider*>(&provider);
    }
    if(code)*code=vr::VRInitError_Init_InterfaceNotFound;
    return nullptr;
}

extern "C" bool orbit_display_test(){
    Tracking motion{};
    motion.head.position[0]=0.22f; motion.head.rotation[3]=1;
    motion.head.velocity[0]=0.5f; motion.head.angular[1]=1.7f;
    const auto sample=headsetPose(motion,true);
    if(!sample.poseIsValid||sample.vecVelocity[0]!=0||sample.vecAngularVelocity[1]!=0
        || sample.vecPosition[0]!=motion.head.position[0]||sample.qRotation.w!=1)return false;
    if(convert(motion.head,true,true).vecAngularVelocity[1]==0)return false;
    Headset h;
    h.width=2880;h.height=1536;
    h.initial.fov[1][0]=-1.1f;h.initial.fov[1][1]=1.2f;
    h.initial.fov[1][2]=-0.9f;h.initial.fov[1][3]=0.7f;
    auto* disp=static_cast<vr::IVRDisplayComponent*>(h.GetComponent(vr::IVRDisplayComponent_Version));
    if(!disp||!h.GetComponent(vr::IVRVirtualDisplay_Version)||h.GetComponent("unsupported"))return false;
    float l,r,t,b; disp->GetProjectionRaw(vr::Eye_Right,&l,&r,&t,&b);
    if(l!=-1.1f||r!=1.2f||t!=-0.9f||b!=0.7f)return false;
    uint32_t x,y,w,height;
    disp->GetEyeOutputViewport(vr::Eye_Right,&x,&y,&w,&height);
    if(x!=1440||y||w!=1440||height!=1536)return false;
    disp->GetEyeOutputViewport(vr::Eye_Left,&x,&y,&w,&height);
    const auto uv=disp->ComputeDistortion(vr::Eye_Left,0.2f,0.8f);
    return x==0&&w==1440&&uv.rfGreen[0]==0.2f&&uv.rfBlue[1]==0.8f;
}
