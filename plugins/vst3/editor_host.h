#pragma once
// Full RynthV UI in an isolated Windows process. HWND hosting keeps Rust,
// wgpu, and Python out of the DAW address space.
#include <windows.h>
#include <objbase.h>
#include <shlobj.h>
#include "render_session.h"
#include <filesystem>
#include <fstream>
#include <vector>
#include <cstdint>
#include <stdexcept>
#include <cstring>
#include <string>

namespace rynthv::daw {
namespace fs=std::filesystem;
constexpr std::size_t MaxProject=32ull*1024*1024;
constexpr std::size_t MaxState=2*MaxProject+8;
inline std::vector<char> readState(const fs::path& path) {
    std::error_code ec;
    auto size=fs::file_size(path,ec);
    if(ec)return {};
    if(size<8||size>MaxState)throw std::runtime_error("Invalid host project size");
    std::vector<char> result(static_cast<std::size_t>(size));
    std::ifstream file(path,std::ios::binary);
    if(!file.read(result.data(),static_cast<std::streamsize>(result.size())))throw std::runtime_error("Cannot read host project");
    return result;
}
inline bool validState(const std::vector<char>& state,std::uint32_t& native) {
    if(state.size()<8||state.size()>MaxState)return false;
    std::memcpy(&native,state.data(),4);
    if(!native||native>MaxProject||native>state.size()-8)return false;
    std::uint32_t svp=0;
    std::memcpy(&svp,state.data()+4+native,4);
    return svp>0&&svp<=MaxProject&&state.size()==8ull+native+svp;
}
inline void writeAtomic(const fs::path& dest,const char* bytes,std::size_t size) {
    auto temp=dest;temp+=L".incoming";
    {
        std::ofstream out(temp,std::ios::binary|std::ios::trunc);
        if(!out.write(bytes,static_cast<std::streamsize>(size)))throw std::runtime_error("Cannot write private project state");
    }
    if(!MoveFileExW(temp.c_str(),dest.c_str(),MOVEFILE_REPLACE_EXISTING|MOVEFILE_WRITE_THROUGH)){
        std::error_code ec;fs::remove(temp,ec);throw std::runtime_error("Cannot publish private project state");
    }
}
inline void restoreState(const fs::path& root,const std::vector<char>& state) {
    std::uint32_t native=0;
    if(!validState(state,native))throw std::runtime_error("Invalid embedded project");
    writeAtomic(root/L"project.rvp",state.data()+4,native);
    writeAtomic(root/L"host-state.bin",state.data(),state.size());
}

// A document workspace is shared across every host role. Its lifetime is
// independent of the view, and no scratch path is persisted in DAW files.
inline fs::path ensureWorkspace(RenderSession& session) {
    std::lock_guard<std::mutex> lock(session.workspaceMutex);
    if(session.workspace.empty()) {
        GUID id;
        if(CoCreateGuid(&id)!=S_OK)throw std::runtime_error("Cannot allocate workspace ID");
        wchar_t name[40]{};StringFromGUID2(id,name,40);
        PWSTR raw=nullptr;
        if(FAILED(SHGetKnownFolderPath(FOLDERID_Profile,0,nullptr,&raw)))throw std::runtime_error("Cannot locate user profile");
        fs::path root(raw);CoTaskMemFree(raw);
        root/=L".rynthv-daw-cache";fs::create_directories(root);
        auto folder=root/(std::wstring(L"Editor-")+name);
        if(!fs::create_directory(folder))throw std::runtime_error("Cannot create editor workspace");
        auto owner=std::shared_ptr<fs::path>(new fs::path(folder),[](fs::path* path){
            std::error_code ec;fs::remove_all(*path,ec);delete path;
        });
        session.workspace=folder;session.workspaceOwner=std::move(owner);
    }
    return session.workspace;
}
inline std::vector<char> snapshot(RenderSession& session,bool flush) {
    const auto root=ensureWorkspace(session);
    if(flush&&session.editorActive.load()) {
        std::ofstream(root/L"flush.request").put('1');
        for(int i=0;i<75&&fs::exists(root/L"flush.request");++i)Sleep(10);
        if(fs::exists(root/L"flush.request"))throw std::runtime_error("Editor snapshot timed out");
    }
    auto bytes=readState(root/L"host-state.bin");
    std::uint32_t native=0;
    if(!bytes.empty()&&!validState(bytes,native))throw std::runtime_error("Invalid editor snapshot");
    return bytes;
}
class EditorHost {
    HANDLE process=nullptr;
    DWORD pid=0;
    HWND child=nullptr;
    fs::path root;
    static BOOL CALLBACK find(HWND window,LPARAM arg) {
        auto* self=reinterpret_cast<EditorHost*>(arg);
        DWORD owner=0;GetWindowThreadProcessId(window,&owner);
        if(owner==self->pid&&IsWindowVisible(window)&&!GetWindow(window,GW_OWNER)){
            self->child=window;return FALSE;
        }
        return TRUE;
    }
public:
    ~EditorHost(){close();}
    bool active() const noexcept {return process&&WaitForSingleObject(process,0)==WAIT_TIMEOUT;}
    bool attached() const noexcept {return child&&IsWindow(child);}
    void start(const fs::path& executable,std::wstring command,const fs::path& workspace) {
        root=workspace;
        std::error_code ec;fs::remove(root/L"close.request",ec);fs::remove(root/L"flush.request",ec);
        STARTUPINFOW si{};si.cb=sizeof(si);
        PROCESS_INFORMATION pi{};
        if(!CreateProcessW(executable.c_str(),command.data(),nullptr,nullptr,FALSE,0,nullptr,root.c_str(),&si,&pi))
            throw std::runtime_error("Cannot launch full RynthV editor");
        CloseHandle(pi.hThread);process=pi.hProcess;pid=pi.dwProcessId;
    }
    void resize(HWND parent) noexcept {
        if(!attached())return;
        RECT r{};GetClientRect(parent,&r);
        SetWindowPos(child,nullptr,0,0,r.right-r.left,r.bottom-r.top,SWP_NOZORDER|SWP_NOACTIVATE|SWP_FRAMECHANGED);
    }
    bool poll(HWND parent) noexcept {
        if(!active())return false;
        if(attached())return true;
        child=nullptr;EnumWindows(find,reinterpret_cast<LPARAM>(this));
        if(!child)return true;
        auto style=GetWindowLongPtrW(child,GWL_STYLE);
        SetWindowLongPtrW(child,GWL_STYLE,(style&~(WS_POPUP|WS_CAPTION|WS_THICKFRAME|WS_SYSMENU|WS_MINIMIZEBOX|WS_MAXIMIZEBOX))|WS_CHILD|WS_CLIPSIBLINGS);
        SetLastError(0);
        if(!SetParent(child,parent)&&GetLastError()!=0){
            SetWindowLongPtrW(child,GWL_STYLE,style);
            child=nullptr;return false;
        }
        resize(parent);ShowWindow(child,SW_SHOW);return true;
    }
    void close() noexcept {
        if(!process)return;
        if(active()){
            try {std::ofstream(root/L"close.request").put('1');}catch(...){}
            // UI teardown is not an audio callback. Allow the editor to
            // commit the final transaction; retain last snapshot on crash.
            if(WaitForSingleObject(process,1500)==WAIT_TIMEOUT){
                TerminateProcess(process,1);WaitForSingleObject(process,500);
            }
        }
        CloseHandle(process);process=nullptr;pid=0;child=nullptr;
    }
};
}
