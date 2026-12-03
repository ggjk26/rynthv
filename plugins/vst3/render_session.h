#pragma once
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include <stdexcept>
#include <utility>
#include <filesystem>
#include <memory>

namespace rynthv::daw {
struct Job {
    std::wstring project,voice;
    std::string sourceId;
    std::uint64_t generation=0;
    bool sameTarget(const Job& other) const noexcept {
        return project==other.project&&voice==other.voice&&sourceId==other.sourceId;
    }
};

// Shared by the ARA document roles, or owned by one normal VST3 instrument.
// Worker only receives copied paths, never an ARA object or a host pointer.
class RenderSession {
public:
    using Render = std::vector<float>(*)(const Job&,const std::atomic<std::uint64_t>&);
    std::mutex jobMutex,pcmMutex,workspaceMutex;
    std::filesystem::path workspace;
    std::shared_ptr<void> workspaceOwner;
    std::atomic<bool> editorActive{false};
    Job job;
    std::vector<float> pcm;
    std::string pcmSource;
    std::uint64_t pcmRevision=0; // guarded by pcmMutex
    std::wstring status=L"Select an RVP/SVP project.";
    std::atomic<std::uint64_t> generation{0};
    using ErrorText = std::wstring(*)(const char*);
    explicit RenderSession(Render fn,ErrorText convert=nullptr):render(fn),errorText(convert){}
    ~RenderSession(){stop();}
    RenderSession(const RenderSession&)=delete;
    RenderSession& operator=(const RenderSession&)=delete;

    void submit(Job next,bool force=true) {
        std::lock_guard<std::mutex> lock(jobMutex);
        if(stopping)return;
        const bool same=job.sameTarget(next);
        if(same&&!force)return; // repeated host state from another role
        if(!worker.joinable()&&!next.project.empty())worker=std::thread([this]{work();});
        next.generation=++generation;
        job=std::move(next);
        // Keep a previously completed render during same-target refresh,
        // but never play audio belonging to a different project/voice/source.
        if(!same||job.project.empty()) {
            std::lock_guard<std::mutex> audio(pcmMutex);
            pcm.clear();pcmSource.clear();++pcmRevision;
        }
        pending=!job.project.empty();
        status=pending?(same?L"Updating render (previous cache retained if available)...":L"Rendering project..."):L"Select a project.";
        cv.notify_one();
    }
    void cancel() {
        std::lock_guard<std::mutex> lock(jobMutex);
        ++generation;pending=false;status=L"Render cancelled. Last completed cache retained if available.";
        cv.notify_all();
    }
    Job snapshot(){std::lock_guard<std::mutex> lock(jobMutex);return job;}
    std::wstring message(){std::lock_guard<std::mutex> lock(jobMutex);return status;}
    void setMessage(std::wstring text){std::lock_guard<std::mutex> lock(jobMutex);status=std::move(text);}
private:
    Render render;
    ErrorText errorText;
    std::condition_variable cv;
    bool stopping=false,pending=false;
    std::thread worker;
    void stop() {
        {std::lock_guard<std::mutex> lock(jobMutex);stopping=true;++generation;}
        cv.notify_all();if(worker.joinable())worker.join();
    }
    void work() {
        while(true) {
            Job next;
            {std::unique_lock<std::mutex> lock(jobMutex);
             cv.wait(lock,[&]{return stopping||pending;});
             if(stopping)return;
             next=job;pending=false;}
            try {
                auto result=render(next,generation);
                std::lock_guard<std::mutex> lock(jobMutex);
                if(next.generation!=generation.load())continue;
                {std::lock_guard<std::mutex> audio(pcmMutex);pcm.swap(result);pcmSource=next.sourceId;++pcmRevision;}
                status=L"Ready. Play the DAW timeline.";
            } catch(const std::exception& error) {
                std::lock_guard<std::mutex> lock(jobMutex);
                if(next.generation!=generation.load())continue;
                // UTF-8 conversion is supplied by the Windows bridge; this
                // generic session also works in the portable regression test.
                const std::string message=error.what();
                if(errorText)status=errorText(message.c_str());
                else status.assign(message.begin(),message.end());
            } catch(...) {
                std::lock_guard<std::mutex> lock(jobMutex);
                if(next.generation==generation.load())status=L"Unknown rendering error.";
            }
        }
    }
};
}
