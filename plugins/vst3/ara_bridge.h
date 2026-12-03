// Experimental ARA2 companion API. The graph belongs to the host; a
// document edit must never race the DAW's real-time region traversal.
#pragma once
#include "ARA_API/ARAVST3.h"
#include "ARA_Library/PlugIn/ARAPlug.h"
#include "timeline.h"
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
    void doUpdateAudioSourceContent(AudioSource* source,const ARAContentTimeRange*,ContentUpdateScopes) noexcept override {
        if(source->isSampleAccessEnabled())refresh(static_cast<Source*>(source));
    }
    void didUpdateAudioSourceProperties(AudioSource* source) noexcept override {
        if(source->isSampleAccessEnabled())refresh(static_cast<Source*>(source));
    }
    // Prototype stores no document-level edits. VST3 state owns the external
    // project and voice paths; do not claim ARA archive persistence yet.
    bool doStoreObjectsToArchive(HostArchiveWriter* writer,const StoreObjectsFilter*) noexcept override {
        const ARAByte marker[]={0x52,0x56,0x41,0x01};
        return writer->writeBytesToArchive(0,sizeof(marker),marker);
    }
    bool doRestoreObjectsFromArchive(HostArchiveReader* reader,const RestoreObjectsFilter*) noexcept override {
        ARAByte marker[4]{};
        return reader->getArchiveSize()==sizeof(marker)
            &&reader->readBytesFromArchive(0,sizeof(marker),marker)
            &&marker[0]==0x52&&marker[1]==0x56&&marker[2]==0x41&&marker[3]==0x01;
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
                const float* replacement,std::size_t replacementCount) noexcept {
        auto* doc=getDocumentController<Controller>();
        std::unique_lock<std::recursive_mutex> lock(doc->graph,std::try_to_lock);
        if(!lock||doc->editing||!doc->getDocument())return false;
        // First experiment only permits replacing a single unique audio
        // source attached to this playback renderer. Unrelated sources
        // always keep their original cached signal.
        const Source* unique=nullptr;bool multiple=false;
        for(auto* region:getPlaybackRegions()) {
            auto* source=region->getAudioModification()->getAudioSource<Source>();
            if(unique&&unique!=source)multiple=true;
            unique=source;
        }
        bool audible=false;
        for(auto* region:getPlaybackRegions()) {
            auto* mod=region->getAudioModification();
            auto* source=mod->getAudioSource<Source>();
            if(mod->isDeactivatedForUndoHistory()||source->isDeactivatedForUndoHistory())continue;
            const daw::Region range{region->getStartInPlaybackTime(),region->getDurationInPlaybackTime(),
                region->getStartInAudioModificationTime(),region->getDurationInAudioModificationTime()};
            if(!multiple&&replacement&&replacementCount) {
                audible|=daw::mixRegion(range,replacement,replacementCount,48000.0,hostRate,position,frames,out,channels);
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
