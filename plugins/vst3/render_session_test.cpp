#include "render_session.h"
#include <chrono>
#include <iostream>
#include <memory>
using namespace rynthv::daw;
using namespace std::chrono_literals;
std::atomic<int> started{0},completed{0};
std::atomic<bool> hold{false};
std::vector<float> fakeRender(const Job& job,const std::atomic<std::uint64_t>& current){
    ++started;
    while(hold.load()&&current.load()==job.generation)std::this_thread::sleep_for(1ms);
    ++completed;
    // Even a renderer that finishes after cancellation must not publish.
    return {job.project==L"second"?2.f:1.f};
}
void check(bool condition,const char* message){if(!condition)throw std::runtime_error(message);}
template<class F>void waitFor(F predicate){
    const auto deadline=std::chrono::steady_clock::now()+5s;
    while(!predicate()){
        if(std::chrono::steady_clock::now()>deadline)throw std::runtime_error("worker test timeout");
        std::this_thread::sleep_for(1ms);
    }
}
float cached(RenderSession& session){
    std::lock_guard<std::mutex> lock(session.pcmMutex);
    return session.pcm.empty()?0.f:session.pcm.front();
}
int main(){
    auto editor=std::make_shared<RenderSession>(fakeRender);
    auto playback=editor;
    Job first{L"first",L"voice","source-A",0};
    editor->submit(first);
    waitFor([&]{return cached(*playback)==1.f;});
    check(playback->pcmSource=="source-A","wrong shared source");
    const auto before=editor->generation.load();
    playback->submit(first,false);
    check(editor->generation.load()==before,"duplicate host state re-rendered");

    hold=true;
    editor->submit(first);
    waitFor([]{return started.load()>=2;});
    check(cached(*playback)==1.f,"same-target refresh lost previous cache");
    editor->cancel();
    waitFor([]{return completed.load()>=2;});
    check(cached(*playback)==1.f,"cancel discarded valid cache");

    Job second{L"second",L"voice","source-B",0};
    editor->submit(second);
    waitFor([]{return started.load()>=3;});
    check(cached(*playback)==0.f,"different target reused stale cache");
    hold=false;
    waitFor([&]{return cached(*playback)==2.f;});
    {std::lock_guard<std::mutex> lock(playback->pcmMutex);check(playback->pcmSource=="source-B","source did not change");}
    editor.reset();
    check(cached(*playback)==2.f,"closing editor lost document cache");
    std::cout<<"Shared render session tests passed\n";
}
