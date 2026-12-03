// RynthV project instrument. Native model rendering occurs in a separate
// process; process() only reads the prepared PCM on the DAW sample clock.
#include "public.sdk/source/vst/vstsinglecomponenteffect.h"
#include "public.sdk/source/main/pluginfactory.h"
#include "pluginterfaces/vst/ivstprocesscontext.h"
#include "pluginterfaces/base/ibstream.h"
#include "pluginterfaces/base/fstrdefs.h"
#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "timeline.h"
#include "render_session.h"
#include <memory>
#ifdef RYNTHV_WITH_ARA
#include "ara_bridge.h"
#endif
#include <windows.h>
#include <shellapi.h>
#include <commdlg.h>
#include <commctrl.h>
#include <shobjidl.h>
#include <shlobj.h>
#include <algorithm>
#include <cmath>
#include <condition_variable>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include <atomic>
#include <stdexcept>
#include <cstdint>

using namespace Steinberg;
using namespace Steinberg::Vst;
namespace fs = std::filesystem;
#ifdef RYNTHV_WITH_ARA
using ARA::IPlugInEntryPoint;
using ARA::IPlugInEntryPoint2;
DEF_CLASS_IID (ARA::IMainFactory)
DEF_CLASS_IID (ARA::IPlugInEntryPoint)
DEF_CLASS_IID (ARA::IPlugInEntryPoint2)
namespace rynthv::ara {
IMPLEMENT_FUNKNOWN_METHODS (MainFactory, ARA::IMainFactory, ARA::IMainFactory::iid)
}
#endif
namespace {
#ifdef RYNTHV_WITH_ARA
const FUID kInstrumentId(0xCF5D6151,0x94004DFA,0x8935C31D,0x34031BBE);
const FUID kAraFactoryId(0x46B91614,0x0B3D45F2,0x8E55A715,0x17BB7A22);
#else
const FUID kInstrumentId(0x42B911E7,0xEA3341AC,0xA28BFA01,0x716DBB83);
#endif
constexpr unsigned maxPath = 32767;
constexpr std::size_t maxSamples = 48000ull*600;

std::wstring quote(const std::wstring& s) {
    std::wstring result=L"\"";
    unsigned n=0;
    for (auto ch:s) {
        if(ch==L'\\'){++n;continue;}
        result.append(ch==L'"' ? n*2+1:n,L'\\');
        n=0; result+=ch;
    }
    result.append(n*2,L'\\'); return result+L"\"";
}
fs::path rendererPath() {
    // The installer owns this per-user registration, not the DAW project.
    // Never accept a renderer executable path from saved plug-in state.
    wchar_t registered[32768]{};
    DWORD size=sizeof(registered);
    if(RegGetValueW(HKEY_CURRENT_USER,L"Software\\RynthV\\Install",L"InstallDir",
        RRF_RT_REG_SZ|RRF_SUBKEY_WOW6464KEY,nullptr,registered,&size)==ERROR_SUCCESS) {
        fs::path dir(registered);
        if(dir.is_absolute()) {
            auto renderer=dir/L"rynthv-daw-render.exe";
            if(fs::is_regular_file(renderer))return renderer;
        }
    }
    // Compatibility with previous MSIX development builds.
    PWSTR local=nullptr;
    if(FAILED(SHGetKnownFolderPath(FOLDERID_LocalAppData,0,nullptr,&local)))
        throw std::runtime_error("Cannot locate user AppData");
    fs::path path(local);
    CoTaskMemFree(local);
    return path/L"Microsoft"/L"WindowsApps"/L"rynthv-daw-render-bridge.exe";
}
struct TempDir {
    fs::path path;
    TempDir() {
        GUID id; if(CoCreateGuid(&id)!=S_OK) throw std::runtime_error("Cannot allocate job ID");
        wchar_t name[40]; StringFromGUID2(id,name,40);
        // Use an ordinary user-owned directory outside AppData virtualization
        // so the packaged renderer and unpackaged host see the same WAV.
        PWSTR raw=nullptr;
        if(FAILED(SHGetKnownFolderPath(FOLDERID_Profile,0,nullptr,&raw))) throw std::runtime_error("Cannot locate user profile");
        fs::path root(raw);CoTaskMemFree(raw);
        root/=L".rynthv-daw-cache";
        fs::create_directories(root);
        path=root/(std::wstring(L"RynthV-")+name);
        if(!fs::create_directory(path)) throw std::runtime_error("Cannot create render directory");
    }
    ~TempDir(){std::error_code e; fs::remove_all(path,e);}
};
// Only the bridge's IEEE float32 mono 48 kHz PCM is accepted.
std::vector<float> readWav(const fs::path& path) {
    if(fs::file_size(path)>maxSamples*4+65536) throw std::runtime_error("WAV too large");
    std::ifstream f(path,std::ios::binary);
    auto read=[&](void* data,std::streamsize size){
        if(!f.read(static_cast<char*>(data),size)) throw std::runtime_error("Invalid WAV");
    };
    auto word=[&](){uint32_t n;read(&n,4);return n;};
    char id[4];read(id,4); if(std::memcmp(id,"RIFF",4))throw std::runtime_error("Not RIFF");
    word();read(id,4);if(std::memcmp(id,"WAVE",4))throw std::runtime_error("Not WAVE");
    bool fmt=false;
    while(f.peek()!=EOF) {
        read(id,4); uint32_t size=word();
        auto start=f.tellg();
        if(!std::memcmp(id,"fmt ",4)) {
            uint16_t type,channels,bits,align; uint32_t rate,bytes;
            if(size<16)throw std::runtime_error("Short WAV format");
            read(&type,2);read(&channels,2);read(&rate,4);read(&bytes,4);read(&align,2);read(&bits,2);
            fmt=type==3&&channels==1&&rate==48000&&bits==32&&align==4;
        } else if(!std::memcmp(id,"data",4)) {
            if(!fmt||size%4||size/4>maxSamples||!size)throw std::runtime_error("Invalid float WAV data");
            std::vector<float> result(size/4);read(result.data(),size);
            for(float v:result)if(!std::isfinite(v))throw std::runtime_error("Nonfinite PCM");
            return result;
        }
        f.seekg(start+std::streamoff(size)+std::streamoff(size%2));
        if(!f) break;
    }
    throw std::runtime_error("No PCM data");
}
using rynthv::daw::Job;
using rynthv::daw::RenderSession;
std::wstring errorText(const char* message) {
    int count=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,message,-1,nullptr,0);
    if(count<=0)return L"Render failed (invalid UTF-8 diagnostic).";
    std::wstring text(static_cast<std::size_t>(count),L'\0');
    MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,message,-1,text.data(),count);
    text.pop_back();return text;
}
std::vector<float> render(const Job& job,const std::atomic<uint64_t>& current) {
    TempDir temp;
    auto exe=rendererPath(), wav=temp.path/L"vocal.wav", report=temp.path/L"render.txt";
    if(GetFileAttributesW(exe.c_str())==INVALID_FILE_ATTRIBUTES)throw std::runtime_error("RynthV renderer missing; repair the RynthV installation");
    std::wstring cmd=quote(exe.wstring())+L" --project "+quote(job.project)+L" --wav "+quote(wav.wstring());
    if(!job.voice.empty())cmd+=L" --voice "+quote(job.voice);
    cmd+=L" --report "+quote(report.wstring());
    STARTUPINFOW si{};si.cb=sizeof(si); PROCESS_INFORMATION pi{};
    if(!CreateProcessW(exe.c_str(),cmd.data(),nullptr,nullptr,FALSE,CREATE_NO_WINDOW|CREATE_SUSPENDED,nullptr,
                       temp.path.c_str(),&si,&pi))throw std::runtime_error("Cannot start render helper");
    // A job object prevents orphan Python/Torch workers when the host closes
    // or the user selects another project. Never terminate unrelated tasks.
    HANDLE group=CreateJobObjectW(nullptr,nullptr);
    if(group) {
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limit{};
        limit.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if(!SetInformationJobObject(group,JobObjectExtendedLimitInformation,&limit,sizeof(limit))
           || !AssignProcessToJobObject(group,pi.hProcess)) { CloseHandle(group);group=nullptr; }
    }
    if(ResumeThread(pi.hThread)==DWORD(-1)) { TerminateProcess(pi.hProcess,1); CloseHandle(pi.hThread); CloseHandle(pi.hProcess); if(group)CloseHandle(group); throw std::runtime_error("Cannot start renderer thread"); }
    CloseHandle(pi.hThread);
    DWORD exitCode=1;
    while(true) {
        auto result=WaitForSingleObject(pi.hProcess,100);
        if(result==WAIT_OBJECT_0){GetExitCodeProcess(pi.hProcess,&exitCode);break;}
        if(result==WAIT_FAILED||current.load()!=job.generation) {
            if(group)TerminateJobObject(group,1);else TerminateProcess(pi.hProcess,1);
            WaitForSingleObject(pi.hProcess,5000);break;
        }
    }
    CloseHandle(pi.hProcess); if(group)CloseHandle(group);
    if(exitCode!=0) {
        std::error_code error;
        auto length=fs::file_size(report,error);
        if(!error&&length>0&&length<=16384) {
            std::ifstream input(report,std::ios::binary);
            std::string message(static_cast<std::size_t>(length),'\0');
            if(input.read(message.data(),static_cast<std::streamsize>(length)))
                throw std::runtime_error(message);
        }
        throw std::runtime_error("Render helper failed (exit "+std::to_string(exitCode)+"); check project voice and RynthV settings");
    }
    return readWav(wav);
}
class Instrument;
class View final : public CPluginView {
    Instrument* owner;
    HWND panel=nullptr,status=nullptr;
    static LRESULT CALLBACK callback(HWND,UINT,WPARAM,LPARAM,UINT_PTR,DWORD_PTR);
public:
    explicit View(Instrument*);
    ~View() override;
    tresult PLUGIN_API isPlatformTypeSupported(FIDString type) override {
        return type&&!std::strcmp(type,kPlatformTypeHWND)?kResultTrue:kResultFalse;
    }
    tresult PLUGIN_API attached(void* parent,FIDString type) override;
    tresult PLUGIN_API removed() override;
};

class Instrument final : public SingleComponentEffect
#ifdef RYNTHV_WITH_ARA
    , public IPlugInEntryPoint, public IPlugInEntryPoint2
#endif
{
#ifdef RYNTHV_WITH_ARA
    ARA::PlugIn::PlugInExtension araExtension;
#endif
    std::shared_ptr<RenderSession> session=std::make_shared<RenderSession>(render,errorText);
    std::atomic<double> rate{48000.0};
#ifdef RYNTHV_WITH_ARA
    bool editorIsOpen=false;
    std::string selectedSource() {
        auto* doc=araExtension.getDocumentController<rynthv::ara::Controller>();
        if(!doc)return {};
        std::lock_guard<std::recursive_mutex> lock(doc->graph);
        if(!doc->getDocument())return {};
        const ARA::PlugIn::AudioSource* source=nullptr;
        if(editorIsOpen)if(auto* view=araExtension.getEditorView()) {
            for(auto* region:view->getViewSelection().getEffectivePlaybackRegions()) {
                auto* candidate=region->getAudioModification()->getAudioSource();
                if(source&&candidate!=source)return {};
                source=candidate;
            }
        }
        if(!source) {
            for(auto* candidate:doc->getDocument()->getAudioSources()) {
                if(candidate->isDeactivatedForUndoHistory())continue;
                if(source&&candidate!=source)return {};
                source=candidate;
            }
        }
        return source?source->getPersistentID():std::string{};
    }
#endif
    void submit(Job next,bool force=true) {
        try {session->submit(std::move(next),force);}
        catch(const std::exception&) {session->setMessage(L"Cannot start background render worker.");}
    }
public:
    static FUnknown* create(void*) { return static_cast<IComponent*>(new Instrument); }
    ~Instrument() override = default;
    tresult PLUGIN_API initialize(FUnknown* ctx) override {
        if(SingleComponentEffect::initialize(ctx)!=kResultOk)return kResultFalse;
        addAudioOutput(STR16("Stereo Output"),SpeakerArr::kStereo);
#ifdef RYNTHV_WITH_ARA
        addAudioInput(STR16("Stereo Input"),SpeakerArr::kStereo);
#else
        addEventInput(STR16("MIDI (timeline mode)"),16);
#endif
        processContextRequirements.needProjectTimeMusic();
        processContextRequirements.needTransportState();
        return kResultOk;
    }
    tresult PLUGIN_API terminate() override {
#ifndef RYNTHV_WITH_ARA
        session->cancel();
#endif
        return SingleComponentEffect::terminate();
    }
    tresult PLUGIN_API setBusArrangements(SpeakerArrangement* in,int32 ni,SpeakerArrangement* out,int32 no) override {
#ifdef RYNTHV_WITH_ARA
        if(ni!=1||!in||in[0]!=SpeakerArr::kStereo)return kResultFalse;
#else
        if(ni!=0)return kResultFalse;
#endif
        if(no!=1||!out||out[0]!=SpeakerArr::kStereo)return kResultFalse;
        return SingleComponentEffect::setBusArrangements(in,ni,out,no);
    }
    tresult PLUGIN_API setupProcessing(ProcessSetup& setup) override {
        if(!std::isfinite(setup.sampleRate)||setup.sampleRate<=0)return kResultFalse;
        rate.store(setup.sampleRate);return SingleComponentEffect::setupProcessing(setup);
    }
    tresult PLUGIN_API canProcessSampleSize(int32 size) override {
        return size==kSample32?kResultTrue:kResultFalse;
    }
    tresult PLUGIN_API setProcessing(TBool) override {return kResultOk;}
#ifdef RYNTHV_WITH_ARA
    const ARA::ARAFactory* PLUGIN_API getFactory() override {return rynthv::ara::factory();}
    const ARA::ARAPlugInExtensionInstance* PLUGIN_API bindToDocumentController(ARA::ARADocumentControllerRef) override {return nullptr;}
    const ARA::ARAPlugInExtensionInstance* PLUGIN_API bindToDocumentControllerWithRoles(
        ARA::ARADocumentControllerRef doc, ARA::ARAPlugInInstanceRoleFlags known, ARA::ARAPlugInInstanceRoleFlags assigned) override {
        auto* instance=araExtension.bindToARA(doc,known,assigned);
        if(instance) {
            auto* controller=araExtension.getDocumentController<rynthv::ara::Controller>();
            try {controller->attachSession(session);}
            catch(...) {session->setMessage(L"Cannot restore ARA render session.");}
        }
        return instance;
    }
    OBJ_METHODS(Instrument, SingleComponentEffect)
    DEFINE_INTERFACES
        DEF_INTERFACE(IPlugInEntryPoint)
        DEF_INTERFACE(IPlugInEntryPoint2)
    END_DEFINE_INTERFACES(SingleComponentEffect)
    REFCOUNT_METHODS(SingleComponentEffect)
    void editorOpen(bool open) noexcept {
        editorIsOpen=open;
        if(auto* view=araExtension.getEditorView())view->setEditorOpen(open);
    }
#endif
    tresult PLUGIN_API process(ProcessData& data) override {
        if(data.numOutputs<1||!data.outputs||data.numSamples<=0)return kResultOk;
        auto& bus=data.outputs[0];
        if(data.symbolicSampleSize!=kSample32||!bus.channelBuffers32)return kResultFalse;
        if(bus.numChannels<=0)return kResultOk;
        const auto flags=bus.numChannels>=64?~uint64_t(0):((uint64_t(1)<<bus.numChannels)-1);
#ifdef RYNTHV_WITH_ARA
        // Non-playback ARA roles and unbound instances must preserve input.
        auto* renderer=araExtension.getPlaybackRenderer<rynthv::ara::RegionRenderer>();
        if(!renderer) {
            bus.silenceFlags=flags;
            for(int32 c=0;c<bus.numChannels;++c) {
                auto* output=bus.channelBuffers32[c];
                if(!output)continue;
                const float* input=nullptr;
                if(data.numInputs>0&&data.inputs&&data.inputs[0].channelBuffers32&&c<data.inputs[0].numChannels)
                    input=data.inputs[0].channelBuffers32[c];
                if(input) {
                    std::memmove(output,input,static_cast<size_t>(data.numSamples)*sizeof(float));
                    if(!(data.inputs[0].silenceFlags&(uint64_t(1)<<c)))bus.silenceFlags&=~(uint64_t(1)<<c);
                } else std::fill_n(output,data.numSamples,0.f);
            }
            return kResultOk;
        }
#endif
        bus.silenceFlags=flags;
        for(int32 c=0;c<bus.numChannels;++c)
            if(bus.channelBuffers32[c])std::fill_n(bus.channelBuffers32[c],data.numSamples,0.f);
        if(!data.processContext||(!(data.processContext->state&ProcessContext::kPlaying)&&data.processMode!=kOffline))return kResultOk;
        // Never wait for model loading, file IO or cache publication.
        std::unique_lock<std::mutex> lock(session->pcmMutex,std::try_to_lock);
#ifdef RYNTHV_WITH_ARA
        static const std::string emptySource;
        const bool audible=renderer->render(bus.channelBuffers32,bus.numChannels,data.numSamples,
            rate.load(),data.processContext->projectTimeSamples,
            lock&&!session->pcm.empty()?session->pcm.data():nullptr,lock?session->pcm.size():0,
            lock?session->pcmSource:emptySource);
        if(audible)bus.silenceFlags=0;
        return kResultOk;
#else
        if(!lock||session->pcm.empty())return kResultOk;
        const auto& pcm=session->pcm;
        const double duration=static_cast<double>(pcm.size())/48000.0;
        const rynthv::daw::Region region{0.0,duration,0.0,duration};
        bool audible=rynthv::daw::mixRegion(region,pcm.data(),pcm.size(),48000.0,
            rate.load(),data.processContext->projectTimeSamples,data.numSamples,
            bus.channelBuffers32,bus.numChannels);
        if(audible)bus.silenceFlags=0;
        return kResultOk;
#endif
    }
    IPlugView* PLUGIN_API createView(FIDString name) override {
        return name&&!std::strcmp(name,ViewType::kEditor)?new View(this):nullptr;
    }
    std::wstring message(){return session->message();}
    void cancelRender(){session->cancel();}
    void openEditor(HWND window){
        try {
            const auto path=session->snapshot().project;
            if(path.empty()){session->setMessage(L"Select a project first.");return;}
            auto exe=rendererPath().parent_path()/L"rynthv.exe";
            if(!fs::is_regular_file(exe)){session->setMessage(L"RynthV editor not found. Open it from Start.");return;}
            const auto args=quote(path);
            auto result=ShellExecuteW(window,L"open",exe.c_str(),args.c_str(),exe.parent_path().c_str(),SW_SHOWNORMAL);
            if(reinterpret_cast<INT_PTR>(result)<=32)session->setMessage(L"Cannot open RynthV editor.");
        } catch(...) {session->setMessage(L"Cannot locate RynthV editor.");}
    }
    void chooseProject(HWND window) {
        wchar_t path[32768]={};
        OPENFILENAMEW ofn{};ofn.lStructSize=sizeof(ofn);ofn.hwndOwner=window;
        ofn.lpstrFilter=L"RynthV / SVP projects\0*.rvp;*.svp\0\0";ofn.lpstrFile=path;ofn.nMaxFile=32768;
        ofn.Flags=OFN_FILEMUSTEXIST|OFN_PATHMUSTEXIST|OFN_NOCHANGEDIR;
        if(GetOpenFileNameW(&ofn)){
            Job next=session->snapshot();next.project=path;
#ifdef RYNTHV_WITH_ARA
            next.sourceId=selectedSource();
            if(next.sourceId.empty()){session->setMessage(L"Select regions from one ARA audio source before opening a project.");return;}
#endif
            submit(std::move(next));markProjectDirty();
        }
    }
    void chooseVoice(HWND window,bool folder) {
        std::wstring voice;
        if(folder) {
            IFileOpenDialog* dialog=nullptr;
            if(SUCCEEDED(CoCreateInstance(CLSID_FileOpenDialog,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&dialog)))) {
                DWORD options=0;dialog->GetOptions(&options);dialog->SetOptions(options|FOS_PICKFOLDERS|FOS_FORCEFILESYSTEM);
                if(SUCCEEDED(dialog->Show(window))) {
                    IShellItem* item=nullptr;
                    if(SUCCEEDED(dialog->GetResult(&item))) {
                        PWSTR p=nullptr;if(SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH,&p))){voice=p;CoTaskMemFree(p);}item->Release();
                    }
                }
                dialog->Release();
            }
        } else {
            wchar_t path[32768]={};OPENFILENAMEW ofn{};ofn.lStructSize=sizeof(ofn);ofn.hwndOwner=window;
            ofn.lpstrFilter=L"Voice bank\0*.nofs\0\0";ofn.lpstrFile=path;ofn.nMaxFile=32768;
            ofn.Flags=OFN_FILEMUSTEXIST|OFN_PATHMUSTEXIST|OFN_NOCHANGEDIR;
            if(GetOpenFileNameW(&ofn))voice=path;
        }
        if(!voice.empty()){auto next=session->snapshot();next.voice=voice;submit(std::move(next));markProjectDirty();}
    }
    void refresh(){submit(session->snapshot());}
    void markProjectDirty(){
        setDirty(true);
#ifdef RYNTHV_WITH_ARA
        if(auto* doc=araExtension.getDocumentController<rynthv::ara::Controller>())
            if(doc->getDocument())doc->notifyDocumentDataChanged();
#endif
    }
    tresult PLUGIN_API getState(IBStream* stream) override {
        if(!stream)return kResultFalse;Job copy=session->snapshot();
        auto bytes=[&](void* p,int32 n){int32 written=0;return stream->write(p,n,&written)==kResultOk&&written==n;};
        auto write=[&](const std::wstring& s){
            uint32 n=static_cast<uint32>(s.size());if(n>maxPath)return false;
            return bytes(&n,4)&&(!n||bytes(const_cast<wchar_t*>(s.data()),n*2));
        };
        uint32 magic=0x32564E52;
        uint32 size=static_cast<uint32>(copy.sourceId.size());
        return size<=65536&&bytes(&magic,4)&&write(copy.project)&&write(copy.voice)&&bytes(&size,4)
            &&(!size||bytes(copy.sourceId.data(),size))?kResultOk:kResultFalse;
    }
    tresult PLUGIN_API setState(IBStream* stream) override {
        if(!stream)return kResultFalse;
        auto read=[&](void* p,int32 n){int32 got=0;return stream->read(p,n,&got)==kResultOk&&got==n;};
        auto str=[&](std::wstring& s){uint32 n=0;if(!read(&n,4)||n>maxPath)return false;s.resize(n);
            return (!n||read(s.data(),n*2))&&s.find(L'\0')==std::wstring::npos;};
        uint32 magic=0;std::wstring project,voice;
        if(!read(&magic,4)||(magic!=0x31564E52&&magic!=0x32564E52)||!str(project)||!str(voice))return kResultFalse;
        std::string source;
        if(magic==0x32564E52) {
            uint32 size=0;if(!read(&size,4)||size>65536)return kResultFalse;
            source.resize(size);
            if(size&&!read(source.data(),size))return kResultFalse;
            if(source.find('\0')!=std::string::npos)return kResultFalse;
        }
        // DAW projects may store relative paths; accept absolute paths only.
        if((!project.empty()&&!fs::path(project).is_absolute())||(!voice.empty()&&!fs::path(voice).is_absolute()))return kResultFalse;
#ifdef RYNTHV_WITH_ARA
        // Empty role state must not erase a document's populated session.
        if(project.empty())return kResultOk;
        if(source.empty()){session->setMessage(L"Legacy ARA state: select a source and reopen the project.");return kResultOk;}
        if(auto* doc=araExtension.getDocumentController<rynthv::ara::Controller>()){
            std::lock_guard<std::recursive_mutex> lock(doc->graph);
            if(doc->archiveRestored)return kResultOk; // archive uses host-remapped source identity
        }
#endif
        submit(Job{std::move(project),std::move(voice),std::move(source),0},false);return kResultOk;
    }
};

View::View(Instrument* p):owner(p){owner->addRef();setRect(ViewRect(0,0,620,270));}
View::~View(){removed();owner->release();}
tresult View::attached(void* parent,FIDString type) {
    if(panel||!parent||isPlatformTypeSupported(type)!=kResultTrue)return kResultFalse;
    panel=CreateWindowExW(0,L"STATIC",L"",WS_CHILD|WS_VISIBLE,0,0,620,270,(HWND)parent,nullptr,nullptr,nullptr);
    if(!panel)return kResultFalse;
    SetWindowSubclass(panel,callback,1,reinterpret_cast<DWORD_PTR>(this));
    auto label=[&](const wchar_t* text,int x,int y,int w,int h){
        return CreateWindowExW(0,L"STATIC",text,WS_CHILD|WS_VISIBLE,x,y,w,h,panel,nullptr,nullptr,nullptr);
    };
    auto button=[&](const wchar_t* text,int x,int y,int w,int id){
        CreateWindowExW(0,L"BUTTON",text,WS_CHILD|WS_VISIBLE|BS_PUSHBUTTON,x,y,w,30,panel,(HMENU)(INT_PTR)id,nullptr,nullptr);
    };
    label(L"RynthV  |  Project instrument",16,16,520,24);
    button(L"Open RVP / SVP",16,50,158,1);button(L"Voice file",184,50,104,2);
    button(L"SV2 folder",298,50,104,3);button(L"Re-render",412,50,132,4);
    button(L"Cancel render",16,91,148,5);
    button(L"Open in RynthV",174,91,158,6);
    status=label(owner->message().c_str(),16,136,588,84);
    label(L"Timeline-synced cached vocals. Edit in RynthV, save, then Re-render.",16,232,588,32);
    SetTimer(panel,1,300,nullptr);
    const auto result=CPluginView::attached(parent,type);
#ifdef RYNTHV_WITH_ARA
    if(result==kResultOk)owner->editorOpen(true);
#endif
    return result;
}
tresult View::removed() {
#ifdef RYNTHV_WITH_ARA
    if(panel)owner->editorOpen(false);
#endif
    if(panel){KillTimer(panel,1);RemoveWindowSubclass(panel,callback,1);DestroyWindow(panel);panel=nullptr;status=nullptr;}
    return CPluginView::removed();
}
LRESULT CALLBACK View::callback(HWND hwnd,UINT message,WPARAM w,LPARAM l,UINT_PTR,DWORD_PTR ref) {
    auto* view=reinterpret_cast<View*>(ref);
    if(message==WM_COMMAND&&HIWORD(w)==BN_CLICKED){
        switch(LOWORD(w)){case 1:view->owner->chooseProject(hwnd);break;case 2:view->owner->chooseVoice(hwnd,false);break;
        case 3:view->owner->chooseVoice(hwnd,true);break;case 4:view->owner->refresh();break;case 5:view->owner->cancelRender();break;case 6:view->owner->openEditor(hwnd);break;}
        return 0;
    }
    if(message==WM_TIMER&&view->status){SetWindowTextW(view->status,view->owner->message().c_str());return 0;}
    return DefSubclassProc(hwnd,message,w,l);
}
}
BEGIN_FACTORY("RynthV", "https://github.com/ggjk26/rynthv", "", PFactoryInfo::kUnicode)
#ifdef RYNTHV_WITH_ARA
DEF_CLASS2(INLINE_UID_FROM_FUID(kInstrumentId), PClassInfo::kManyInstances,
    kVstAudioEffectClass, "RynthV ARA2 Preview", 0, "Fx|OnlyARA", "0.1.0", kVstVersionString, Instrument::create)
DEF_CLASS2(INLINE_UID_FROM_FUID(kAraFactoryId), PClassInfo::kManyInstances,
    kARAMainFactoryClass, "RynthV ARA2 Preview", 0, "", "0.1.0", kVstVersionString, rynthv::ara::MainFactory::create)
#else
DEF_CLASS2(INLINE_UID_FROM_FUID(kInstrumentId), PClassInfo::kManyInstances,
    kVstAudioEffectClass, "RynthV", 0, PlugType::kInstrument, "0.1.0", kVstVersionString, Instrument::create)
#endif
END_FACTORY
