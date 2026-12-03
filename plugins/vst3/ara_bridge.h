// Experimental ARA2 companion API. The graph belongs to the host; a
// document edit must never race the DAW's real-time region traversal.
#pragma once
#include "ARA_API/ARAVST3.h"
#include "ARA_Library/PlugIn/ARAPlug.h"
#include "timeline.h"
#include "render_session.h"
#include "editor_host.h"
#include <memory>
#include <filesystem>
#include <optional>
#include <mutex>
#include <vector>
#include <algorithm>
#include <cstdint>
#include <limits>
#include <cmath>

namespace rynthv::ara {
using namespace ARA;
using namespace ARA::PlugIn;

class Source final : public AudioSource {
public:
    using AudioSource::AudioSource;
    std::vector<std::vector<float>> pcm;
    double rate=0;
    void clear() noexcept { pcm.clear(); rate=0; }
    std::size_t samples() const noexcept {
        return pcm.empty()?0:pcm.size()*pcm.front().size();
    }
    // This prototype caches short mono/stereo originals on the host's
    // non-real-time model thread only. No host audio reader in process().
    void cache(std::size_t budget) noexcept {
        clear();
        try {
            const auto count=getSampleCount();
            const auto channels=getChannelCount();
            const double sr=getSampleRate();
            if(count<=0||channels<1||channels>2||!std::isfinite(sr)||sr<=0
               ||static_cast<std::uint64_t>(count)>budget/static_cast<unsigned>(channels))
                return;
            std::vector<std::vector<float>> pending(static_cast<std::size_t>(channels),
                std::vector<float>(static_cast<std::size_t>(count)));
            HostAudioReader reader(this);
            for(ARASamplePosition start=0;start<count;) {
                const auto frames=std::min<ARASampleCount>(count-start,32768);
                void* out[2]{};
                for(ARAChannelCount c=0;c<channels;++c)out[c]=pending[c].data()+start;
                if(!reader.readAudioSamples(start,frames,out))return;
                start+=frames;
            }
            for(auto& row:pending)for(auto& v:row)if(!std::isfinite(v))v=0;
            pcm.swap(pending);rate=sr;
        } catch(...) { clear(); }
    }
};

class RegionRenderer;

class Controller : public DocumentController {
public:
    using DocumentController::DocumentController;
    // Hooks can be nested on the host's model thread. Real-time readers
    // try-lock and skip a block rather than waiting during an edit.
    std::recursive_mutex graph;
    bool editing=false;
    // All companion instances bound to this document share one worker/cache.
    std::shared_ptr<daw::RenderSession> session;
    bool archiveRestored=false;
    std::optional<daw::Job> pendingRestore;
    std::vector<char> pendingEmbedded;
    void attachSession(std::shared_ptr<daw::RenderSession>& instance) {
        std::lock_guard<std::recursive_mutex> lock(graph);
        if(!session)session=instance;
        else instance=session;
        if(pendingRestore) {
            if(!pendingEmbedded.empty()){
                auto root=daw::ensureWorkspace(*session);
                daw::restoreState(root,pendingEmbedded);
                pendingRestore->project=(root/L"project.rvp").wstring();
                pendingEmbedded.clear();
            }
            session->submit(*pendingRestore,false);
            pendingRestore.reset();
        }
    }
protected:
    void willBeginEditing() noexcept override { graph.lock();editing=true; }
    void didEndEditing() noexcept override { editing=false;graph.unlock(); }
    // The current project renderer uses seconds from the saved score rather
    // than host tempo content. Record invalidation without claiming tempo
    // conversion or time stretching support.
    std::uint64_t musicalContextRevision=0;
    void doUpdateMusicalContextContent(MusicalContext*,const ARAContentTimeRange*,ContentUpdateScopes) noexcept override {
        ++musicalContextRevision;
    }
    AudioSource* doCreateAudioSource(Document* document,ARAAudioSourceHostRef ref) noexcept override {
        return new Source(document,ref);
    }
    void willEnableAudioSourceSamplesAccess(AudioSource* source,bool enable) noexcept override {
        if(!enable){std::lock_guard<std::recursive_mutex> lock(graph);static_cast<Source*>(source)->clear();}
    }
    void didEnableAudioSourceSamplesAccess(AudioSource* source,bool enable) noexcept override {
        if(enable)refresh(static_cast<Source*>(source));
    }
    void doUpdateAudioSourceContent(AudioSource* source,const ARAContentTimeRange*,ContentUpdateScopes scopes) noexcept override {
        if(scopes.affectSamples()&&source->isSampleAccessEnabled())refresh(static_cast<Source*>(source));
    }
    void didUpdateAudioSourceProperties(AudioSource* source) noexcept override {
        if(source->isSampleAccessEnabled())refresh(static_cast<Source*>(source));
    }
    // Full document archives contain score bytes, never a temporary workspace
    // path or voice weights. Partial object copies omit the global binding.
    bool doStoreObjectsToArchive(HostArchiveWriter* writer,const StoreObjectsFilter* filter) noexcept override {
        try {
            std::lock_guard<std::recursive_mutex> lock(graph);
            const ARAByte legacy[]={0x52,0x56,0x41,0x01};
            if(!filter||!filter->shouldStoreDocumentData())return writer->writeBytesToArchive(0,sizeof(legacy),legacy);
            auto job=session?session->snapshot():pendingRestore.value_or(daw::Job{});
            const auto embedded=session?daw::snapshot(*session,true):pendingEmbedded;
            if(!embedded.empty())job.project.clear();
            bool included=false;
            for(const auto* source:filter->getAudioSourcesToStore())
                if(source->getPersistentID()==job.sourceId)included=true;
            if(!included||(job.project.empty()&&embedded.empty()))return writer->writeBytesToArchive(0,sizeof(legacy),legacy);
            if(job.project.size()>32767||job.voice.size()>32767||job.sourceId.size()>65536)return false;
            std::vector<ARAByte> bytes{0x52,0x56,0x41,0x03};
            auto number=[&](std::uint32_t n){
                for(unsigned shift=0;shift<32;shift+=8)bytes.push_back(static_cast<ARAByte>((n>>shift)&255));
            };
            auto wide=[&](const std::wstring& str){
                number(static_cast<std::uint32_t>(str.size()));
                for(wchar_t ch:str){
                    const auto value=static_cast<std::uint16_t>(ch);
                    bytes.push_back(static_cast<ARAByte>(value&255));
                    bytes.push_back(static_cast<ARAByte>(value>>8));
                }
            };
            wide(job.project);wide(job.voice);
            number(static_cast<std::uint32_t>(job.sourceId.size()));
            for(unsigned char ch:job.sourceId)bytes.push_back(static_cast<ARAByte>(ch));
            number(static_cast<std::uint32_t>(embedded.size()));
            for(unsigned char ch:embedded)bytes.push_back(static_cast<ARAByte>(ch));
            return writer->writeBytesToArchive(0,bytes.size(),bytes.data());
        } catch(...) {return false;}
    }
    bool doRestoreObjectsFromArchive(HostArchiveReader* reader,const RestoreObjectsFilter* filter) noexcept override {
        try {
            std::lock_guard<std::recursive_mutex> lock(graph);
            const auto size=reader->getArchiveSize();
            if(size<4||size>daw::MaxState+200000)return false;
            std::vector<ARAByte> bytes(static_cast<std::size_t>(size));
            if(!reader->readBytesFromArchive(0,size,bytes.data()))return false;
            if(bytes[0]!=0x52||bytes[1]!=0x56||bytes[2]!=0x41)return false;
            if(bytes[3]==1)return size==4;
            if(bytes[3]!=2&&bytes[3]!=3)return false;
            if(!filter||!filter->shouldRestoreDocumentData())return true;
            std::size_t pos=4;
            auto number=[&](std::uint32_t& value){
                if(bytes.size()-pos<4)return false;
                value=0;
                for(unsigned shift=0;shift<32;shift+=8)
                    value|=static_cast<std::uint32_t>(static_cast<unsigned char>(bytes[pos++]))<<shift;
                return true;
            };
            auto wide=[&](std::wstring& str){
                std::uint32_t n=0;
                if(!number(n)||n>32767||n>(bytes.size()-pos)/2)return false;
                str.resize(n);
                for(auto& ch:str){
                    const auto low=static_cast<unsigned char>(bytes[pos++]);
                    const auto high=static_cast<unsigned char>(bytes[pos++]);
                    ch=static_cast<wchar_t>(low|(high<<8));
                }
                return str.find(L'\0')==std::wstring::npos;
            };
            daw::Job job;
            std::uint32_t count=0;
            if(!wide(job.project)||!wide(job.voice)||!number(count)||!count||count>65536||count>bytes.size()-pos)return false;
            job.sourceId.assign(reinterpret_cast<const char*>(bytes.data()+pos),count);
            pos+=count;
            std::vector<char> embedded;
            if(bytes[3]==3){
                std::uint32_t payload=0,native=0;
                if(!number(payload)||payload>daw::MaxState||payload!=bytes.size()-pos)return false;
                embedded.assign(reinterpret_cast<const char*>(bytes.data()+pos),reinterpret_cast<const char*>(bytes.data()+pos+payload));
                if(payload&&!daw::validState(embedded,native))return false;
                pos+=payload;
            }
            if(pos!=bytes.size())return false;
            if(job.sourceId.find('\0')!=std::string::npos||(embedded.empty()&&!std::filesystem::path(job.project).is_absolute())
                ||(!job.voice.empty()&&!std::filesystem::path(job.voice).is_absolute()))return false;
            auto* source=filter->getAudioSourceToRestoreStateWithID(job.sourceId.c_str());
            if(!source)return true; // source omitted by host restore filter
            job.sourceId=source->getPersistentID();
            if(session){
                if(session->editorActive.load())return false;
                if(!embedded.empty()){
                    auto root=daw::ensureWorkspace(*session);
                    daw::restoreState(root,embedded);
                    job.project=(root/L"project.rvp").wstring();
                }
                session->submit(job,false);
            } else {
                pendingEmbedded=std::move(embedded);
                pendingRestore=std::move(job);
            }
            archiveRestored=true;
            return true;
        } catch(...) {return false;}
    }
    // Poll publication on the host model thread, not from the render worker.
    // This also invalidates the previous source when the user changes target.
    std::uint64_t notifiedRevision=0;
    std::string notifiedSource;
    void willNotifyModelUpdates() noexcept override {
        try {
            std::lock_guard<std::recursive_mutex> graphLock(graph);
            if(!session||!getDocument())return;
            std::string sourceId;
            std::uint64_t revision;
            {
                std::unique_lock<std::mutex> lock(session->pcmMutex,std::try_to_lock);
                if(!lock||session->pcmRevision==notifiedRevision)return;
                revision=session->pcmRevision;
                sourceId=session->pcmSource;
            }
            for(auto* source:getDocument()->getAudioSources()) {
                if(source->getPersistentID()!=sourceId&&source->getPersistentID()!=notifiedSource)continue;
                for(auto* mod:source->getAudioModifications()) {
                    if(mod->isDeactivatedForUndoHistory())continue;
                    notifyAudioModificationContentChanged(mod,ContentUpdateScopes::samplesAreAffected());
                    for(auto* region:mod->getPlaybackRegions())
                        notifyPlaybackRegionContentChanged(region,ContentUpdateScopes::samplesAreAffected());
                }
            }
            notifiedRevision=revision;
            notifiedSource=std::move(sourceId);
        } catch(...) {}
    }
    PlaybackRenderer* doCreatePlaybackRenderer() noexcept override;
private:
    void refresh(Source* source) noexcept {
        std::lock_guard<std::recursive_mutex> lock(graph);
        // Bound original source cache to 128 MiB per document. Additional
        // sources can be loaded later as earlier sources are removed.
        constexpr std::size_t capacity=32ull*1024*1024;
        std::size_t used=0;
        if(auto* document=getDocument()) {
            for(auto* other:document->getAudioSources<Source>())
                if(other!=source)used+=std::min(capacity-used,other->samples());
        }
        source->cache(capacity-used);
    }
};

class RegionRenderer final : public PlaybackRenderer {
public:
    using PlaybackRenderer::PlaybackRenderer;
    bool render(float* const* out,int channels,int frames,double hostRate,std::int64_t position,
                const float* replacement,std::size_t replacementCount,const std::string& replacementSource) noexcept {
        auto* doc=getDocumentController<Controller>();
        std::unique_lock<std::recursive_mutex> lock(doc->graph,std::try_to_lock);
        if(!lock||doc->editing||!doc->getDocument())return false;
        bool audible=false;
        for(auto* region:getPlaybackRegions()) {
            auto* mod=region->getAudioModification();
            auto* source=mod->getAudioSource<Source>();
            if(mod->isDeactivatedForUndoHistory()||source->isDeactivatedForUndoHistory())continue;
            const daw::Region range{region->getStartInPlaybackTime(),region->getDurationInPlaybackTime(),
                region->getStartInAudioModificationTime(),region->getDurationInAudioModificationTime()};
            if(replacement&&replacementCount&&!replacementSource.empty()&&source->getPersistentID()==replacementSource) {
                audible|=daw::mixRegion(range,replacement,replacementCount,48000.0,hostRate,position,frames,out,channels,2);
            } else if(!source->pcm.empty()) {
                for(int c=0;c<channels;++c) {
                    const auto& input=source->pcm[std::min<std::size_t>(c,source->pcm.size()-1)];
                    float* buffer[]={out[c]};
                    audible|=daw::mixRegion(range,input.data(),input.size(),source->rate,hostRate,position,frames,buffer,1);
                }
            }
        }
        return audible;
    }
protected:
    void willAddPlaybackRegion(PlaybackRegion*) noexcept override {getDocumentController<Controller>()->graph.lock();}
    void didAddPlaybackRegion(PlaybackRegion*) noexcept override {getDocumentController<Controller>()->graph.unlock();}
    void willRemovePlaybackRegion(PlaybackRegion*) noexcept override {getDocumentController<Controller>()->graph.lock();}
    void didRemovePlaybackRegion(PlaybackRegion*) noexcept override {getDocumentController<Controller>()->graph.unlock();}
};

inline PlaybackRenderer* Controller::doCreatePlaybackRenderer() noexcept {
    return new RegionRenderer(this);
}

class Config : public FactoryConfig {
public:
    ARAAPIGeneration getLowestSupportedApiGeneration() const noexcept override {return kARAAPIGeneration_2_0_Final;}
    const char* getFactoryID() const noexcept override {return "org.rynthv.ara2.preview.factory.1";}
    const char* getPlugInName() const noexcept override {return "RynthV ARA2 Preview";}
    const char* getManufacturerName() const noexcept override {return "RynthV";}
    const char* getInformationURL() const noexcept override {return "https://github.com/ggjk26/rynthv";}
    const char* getVersion() const noexcept override {return "0.1.0";}
    const char* getDocumentArchiveID() const noexcept override {return "org.rynthv.ara2.preview.archive.1";}
};
inline const ARAFactory* factory() noexcept {
    return PlugInEntry::getPlugInEntry<Config,Controller>()->getFactory();
}

class MainFactory final : public ARA::IMainFactory {
public:
    MainFactory(){FUNKNOWN_CTOR}
    virtual ~MainFactory() {FUNKNOWN_DTOR}
    static Steinberg::FUnknown* create(void*) { return static_cast<ARA::IMainFactory*>(new MainFactory); }
    const ARAFactory* PLUGIN_API getFactory() override {return factory();}
    DECLARE_FUNKNOWN_METHODS
};
}
