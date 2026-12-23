// Portal Anland output for Aquamarine. Hyprland is the sole compositor.
// The host owns dequeue/queue and selects a single Android buffer per tick.
// See src/android/anland/{broker,consumer,protocol}.rs for the wire format.
#include <aquamarine/backend/Backend.hpp>
#include <aquamarine/allocator/Swapchain.hpp>
#include <aquamarine/output/Output.hpp>
#include <aquamarine/input/Input.hpp>
#include <hyprutils/memory/UniquePtr.hpp>
#include <hyprutils/math/Box.hpp>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <dlfcn.h>
#include <poll.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/timerfd.h>
#include <sys/un.h>
#include <sys/mman.h>
#include <unistd.h>
#include <fcntl.h>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <ctime>
#include <chrono>
#include <algorithm>
#include <array>
#include <condition_variable>
#include <mutex>
#include <optional>
#include <bit>
#include <set>
#include <thread>

using namespace Aquamarine;
using namespace Hyprutils::Memory;
using namespace Hyprutils::Math;
template<typename T> using Ref = CSharedPointer<T>;

namespace {
// Keep in step with src/android/anland/protocol.rs and src/core/stylus.rs.
enum : uint32_t {
    INPUT_TOUCH = 1, INPUT_KEY = 2, INPUT_POINTER_MOTION = 3, INPUT_POINTER_BUTTON = 4,
    INPUT_POINTER_AXIS = 5, INPUT_TOUCH_FRAME = 6, INPUT_DISPLAY_REFRESH = 7,
    INPUT_CLIPBOARD = 8, INPUT_TEXT = 9, INPUT_AXIS_FINGER = 13, INPUT_AXIS_STOP = 14,
    INPUT_TABLET_AXES = 15, INPUT_TABLET_TOOL = 16, INPUT_PINCH = 17, INPUT_EVENT_TIME = 18,
    INPUT_DISPLAY_TRANSFORM = 19,
};
enum : uint32_t {
    DATA_MSG_OUTPUT_EVENT = 103,
    OUTPUT_SET_CONSUMER_VAR = 3,
    CONSUMER_VAR_CAPTURE_MOUSE = 1,
};
enum : uint32_t {
    TOOL_IN_PROXIMITY = 1 << 0, TOOL_TIP_DOWN = 1 << 1, TOOL_ERASER = 1 << 2,
    TOOL_BUTTON1 = 1 << 3, TOOL_BUTTON2 = 1 << 4,
};
// evdev codes for the left mouse button and stylus barrel buttons.
constexpr uint32_t BTN_LEFT_CODE = 0x110, BTN_STYLUS_CODE = 0x14b, BTN_STYLUS2_CODE = 0x14c;

// The session chooses the name: some desktops look for eDP-1, a laptop's own
// panel, and others keep settings under the name Portal has always used.
static const char* outputName() {
    auto name = getenv("PORTAL_OUTPUT_NAME");
    return name && *name && strlen(name) < 32 && !strpbrk(name, "\"\\\n") ? name : "ANLAND-1";
}

struct Fd {
    int fd = -1;
    Fd() = default;
    Fd(const Fd&) = delete;
    Fd& operator=(const Fd&) = delete;
    void set(int n = -1) { if (fd >= 0) close(fd); fd = n; }
    ~Fd() { set(); }
};
struct Header { uint32_t kind, bytes; };
struct Screen { uint32_t width, height, format, refresh; };
struct __attribute__((packed)) BufferInfo {
    uint32_t stride, width, height, format;
    uint64_t modifier;
    uint32_t offset;
};
struct Input { Header header; uint32_t type, a, b, c, d; };
struct OutputWire { Header header; uint32_t type, a, b, c, d; };
static_assert(sizeof(Input) == 28 && sizeof(OutputWire) == 28 && sizeof(BufferInfo) == 28);

bool asciiToEvdev(unsigned char ch, uint32_t& code, bool& shift) {
    shift = false;
    switch (ch) {
        case '\n': case '\r': code = 28; return true;
        case '\t': code = 15; return true;
        case '\b': code = 14; return true;
        case ' ': code = 57; return true;
        case 'a': case 'A': code = 30; shift = ch == 'A'; return true;
        case 'b': case 'B': code = 48; shift = ch == 'B'; return true;
        case 'c': case 'C': code = 46; shift = ch == 'C'; return true;
        case 'd': case 'D': code = 32; shift = ch == 'D'; return true;
        case 'e': case 'E': code = 18; shift = ch == 'E'; return true;
        case 'f': case 'F': code = 33; shift = ch == 'F'; return true;
        case 'g': case 'G': code = 34; shift = ch == 'G'; return true;
        case 'h': case 'H': code = 35; shift = ch == 'H'; return true;
        case 'i': case 'I': code = 23; shift = ch == 'I'; return true;
        case 'j': case 'J': code = 36; shift = ch == 'J'; return true;
        case 'k': case 'K': code = 37; shift = ch == 'K'; return true;
        case 'l': case 'L': code = 38; shift = ch == 'L'; return true;
        case 'm': case 'M': code = 50; shift = ch == 'M'; return true;
        case 'n': case 'N': code = 49; shift = ch == 'N'; return true;
        case 'o': case 'O': code = 24; shift = ch == 'O'; return true;
        case 'p': case 'P': code = 25; shift = ch == 'P'; return true;
        case 'q': case 'Q': code = 16; shift = ch == 'Q'; return true;
        case 'r': case 'R': code = 19; shift = ch == 'R'; return true;
        case 's': case 'S': code = 31; shift = ch == 'S'; return true;
        case 't': case 'T': code = 20; shift = ch == 'T'; return true;
        case 'u': case 'U': code = 22; shift = ch == 'U'; return true;
        case 'v': case 'V': code = 47; shift = ch == 'V'; return true;
        case 'w': case 'W': code = 17; shift = ch == 'W'; return true;
        case 'x': case 'X': code = 45; shift = ch == 'X'; return true;
        case 'y': case 'Y': code = 21; shift = ch == 'Y'; return true;
        case 'z': case 'Z': code = 44; shift = ch == 'Z'; return true;
        case '1': case '!': code = 2;  shift = ch == '!'; return true;
        case '2': case '@': code = 3;  shift = ch == '@'; return true;
        case '3': case '#': code = 4;  shift = ch == '#'; return true;
        case '4': case '$': code = 5;  shift = ch == '$'; return true;
        case '5': case '%': code = 6;  shift = ch == '%'; return true;
        case '6': case '^': code = 7;  shift = ch == '^'; return true;
        case '7': case '&': code = 8;  shift = ch == '&'; return true;
        case '8': case '*': code = 9;  shift = ch == '*'; return true;
        case '9': case '(': code = 10; shift = ch == '('; return true;
        case '0': case ')': code = 11; shift = ch == ')'; return true;
        case '-': case '_': code = 12; shift = ch == '_'; return true;
        case '=': case '+': code = 13; shift = ch == '+'; return true;
        case '[': case '{': code = 26; shift = ch == '{'; return true;
        case ']': case '}': code = 27; shift = ch == '}'; return true;
        case ';': case ':': code = 39; shift = ch == ':'; return true;
        case '\'': case '"': code = 40; shift = ch == '"'; return true;
        case '`': case '~': code = 41; shift = ch == '~'; return true;
        case '\\': case '|': code = 43; shift = ch == '|'; return true;
        case ',': case '<': code = 51; shift = ch == '<'; return true;
        case '.': case '>': code = 52; shift = ch == '>'; return true;
        case '/': case '?': code = 53; shift = ch == '?'; return true;
        default: return false;
    }
}

void writeTransformState(uint32_t transform) {
    auto runtime = getenv("XDG_RUNTIME_DIR");
    if (!runtime || !*runtime) return;
    std::string finalPath = std::string(runtime) + "/portal-anland-transform";
    std::string tmpPath = finalPath + ".tmp";
    if (FILE* f = fopen(tmpPath.c_str(), "wb")) {
        fprintf(f, "%u\n", transform);
        fclose(f);
        rename(tmpPath.c_str(), finalPath.c_str());
    }
}

// The screen Android gives Portal: buffer size, refresh and pre-rotation.
struct Screenful {
    unsigned width, height, refresh, transform;
};

// Sends the screen's size, refresh rate and transform to Hyprland as a monitor
// rule over its IPC socket, from a helper thread so the main compositor loop
// never blocks waiting on itself. Hyprland ignores a state event that asks it
// to apply its rule again on any output not backed by DRM, and treats a rule
// that differs only in transform as needing no new mode, so the mode has to be
// named in the rule.
struct RuleWorker {
    std::mutex mu;
    std::condition_variable cv;
    std::optional<Screenful> pending;
    bool stop = false;
    std::thread worker;

    RuleWorker() : worker([this]() { run(); }) {}
    ~RuleWorker() {
        {
            std::lock_guard lock(mu);
            stop = true;
        }
        cv.notify_one();
        if (worker.joinable()) worker.join();
    }
    void request(const Screenful& screen) {
        {
            std::lock_guard lock(mu);
            pending = screen;
        }
        cv.notify_one();
    }
    void run() {
        while (true) {
            Screenful screen{};
            {
                std::unique_lock lock(mu);
                cv.wait(lock, [this]() { return stop || pending.has_value(); });
                if (stop) return;
                screen = *pending;
                pending.reset();
            }
            sendIpc(screen);
        }
    }
    static void sendIpc(const Screenful& s) {
        auto runtime = getenv("XDG_RUNTIME_DIR");
        auto sig = getenv("HYPRLAND_INSTANCE_SIGNATURE");
        if (!runtime || !*runtime || !sig || !*sig) return;
        std::string sockPath = std::string(runtime) + "/hypr/" + sig + "/.socket.sock";
        sockaddr_un addr{.sun_family = AF_UNIX};
        if (sockPath.size() >= sizeof(addr.sun_path)) return;
        strcpy(addr.sun_path, sockPath.c_str());
        char cmd[384];
        int len = snprintf(cmd, sizeof(cmd),
            "eval if _G.portal_set_output then _G.portal_set_output(\"%ux%u@%u.%03u\",%u) "
            "else hl.monitor({output=\"%s\",mode=\"%ux%u@%u.%03u\",position=\"auto\",scale=1,transform=%u}) end",
            s.width, s.height, s.refresh / 1000, s.refresh % 1000, s.transform,
            outputName(), s.width, s.height, s.refresh / 1000, s.refresh % 1000, s.transform);
        if (len <= 0 || len >= int(sizeof(cmd))) return;
        for (int attempt = 0; attempt < 10; ++attempt) {
            Fd sock;
            sock.set(socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0));
            if (sock.fd < 0) return;
            timeval tv{1, 0};
            setsockopt(sock.fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
            setsockopt(sock.fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
            if (connect(sock.fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0) {
                if (send(sock.fd, cmd, size_t(len), MSG_NOSIGNAL) == len) {
                    char reply[64];
                    recv(sock.fd, reply, sizeof(reply), 0);
                }
                return;
            }
            usleep(20000);
        }
    }
};

// Optional runtime probe for Hyprland's pointer-lock state, used to request
// Android pointer capture during games without hardcoding struct offsets.
struct PointerLockProbe {
    using ConstraintsFn = void* (*)(void*);
    using LockedFn = bool (*)(const void*);
    bool resolved = false;
    const CUniquePointer<char>* inputMgr = nullptr;
    ConstraintsFn constraintsFn = nullptr;
    LockedFn lockedFn = nullptr;

    bool isLocked() {
        if (!resolved) {
            resolved = true;
            inputMgr = reinterpret_cast<const CUniquePointer<char>*>(dlsym(RTLD_DEFAULT, "g_pInputManager"));
            constraintsFn = reinterpret_cast<ConstraintsFn>(dlsym(RTLD_DEFAULT, "_ZN13CInputManager18pointerConstraintsEv"));
            lockedFn = reinterpret_cast<LockedFn>(dlsym(RTLD_DEFAULT, "_ZNK28CPointerConstraintController6lockedEv"));
        }
        if (!inputMgr || !constraintsFn || !lockedFn) return false;
        void* mgr = inputMgr->get();
        if (!mgr) return false;
        void* ctrl = constraintsFn(mgr);
        return ctrl ? lockedFn(ctrl) : false;
    }
};

// Optional runtime probe into Hyprland for touch window dragging and resizing
// without hardcoding compositor struct offsets.
//  - Floating window decorations (titlebars and resize borders outside the
//    client surface) are routed as pointer BTN_LEFT so omarchy-hyprland-titlebars
//    runs its floating mouse path instead of its tiled touch path (which pins
//    and unfloats on release), and Hyprland's resize_on_border works by touch.
//  - Client-initiated drags (Wayland xdg_toplevel.move/resize and XWayland
//    _NET_WM_MOVERESIZE) anchor at and follow the pointer in CDragStateController,
//    so Anland syncs the pointer on primary touch down and while a drag is active,
//    then ends the drag on touch up.
struct TouchDragProbe {
    using LayoutDragCtrlFn  = const CUniquePointer<char>* (*)(void*);
    using DragModeFn        = int8_t (*)(const void*);
    using EndDragFn         = bool (*)(void*);
    using ViewStateFn       = const CUniquePointer<char>* (*)();
    using FocusStateFn      = CSharedPointer<char> (*)();
    using FocusMonitorFn    = CSharedPointer<char> (*)(void*);
    using MonitorBoxFn      = CBox (*)(const void*);
    using HitTesterCtorFn   = void (*)(void*, const void*);
    using WindowAtFn        = CSharedPointer<char> (*)(const void*, const Vector2D&, uint16_t, CSharedPointer<char>);
    using IsFloatingFn      = bool (*)(const void*);
    using WindowBoxFn       = CBox (*)(void*, uint64_t);
    using SessionLockedFn   = bool (*)(void*);
    using SetCursorHiddenFn = void (*)(void*, bool);

    static constexpr int8_t   MBIND_INVALID     = -1;
    static constexpr uint16_t PROP_WINDOW_ONLY  = 0;
    static constexpr uint16_t PROP_RESERVED_EXT = 1 << 0;
    static constexpr uint16_t PROP_INPUT_EXT    = 1 << 1;
    static constexpr uint16_t PROP_ALLOW_FLOAT  = 1 << 4;

    bool resolved = false;
    const CUniquePointer<char>* layoutMgr = nullptr;
    LayoutDragCtrlFn dragCtrlFn = nullptr;
    DragModeFn dragModeFn = nullptr;
    EndDragFn endDragFn = nullptr;

    ViewStateFn viewStateFn = nullptr;
    FocusStateFn focusStateFn = nullptr;
    FocusMonitorFn focusMonitorFn = nullptr;
    MonitorBoxFn monLogicalBoxFn = nullptr;
    MonitorBoxFn monUsableBoxFn = nullptr;
    HitTesterCtorFn hitTesterCtorFn = nullptr;
    WindowAtFn windowAtFn = nullptr;
    IsFloatingFn isFloatingFn = nullptr;
    WindowBoxFn windowBoxFn = nullptr;

    const CUniquePointer<char>* sessionLockMgr = nullptr;
    SessionLockedFn sessionLockedFn = nullptr;
    const CUniquePointer<char>* renderer = nullptr;
    SetCursorHiddenFn setCursorHiddenFn = nullptr;

    void resolve() {
        if (resolved) return;
        resolved = true;
        layoutMgr         = reinterpret_cast<const CUniquePointer<char>*>(dlsym(RTLD_DEFAULT, "g_layoutManager"));
        dragCtrlFn        = reinterpret_cast<LayoutDragCtrlFn>(dlsym(RTLD_DEFAULT, "_ZN6Layout14CLayoutManager14dragControllerEv"));
        dragModeFn        = reinterpret_cast<DragModeFn>(dlsym(RTLD_DEFAULT, "_ZNK6Layout13Supplementary20CDragStateController4modeEv"));
        endDragFn         = reinterpret_cast<EndDragFn>(dlsym(RTLD_DEFAULT, "_ZN6Layout14CLayoutManager13endDragTargetEv"));
        viewStateFn       = reinterpret_cast<ViewStateFn>(dlsym(RTLD_DEFAULT, "_ZN7Desktop9viewStateEv"));
        focusStateFn      = reinterpret_cast<FocusStateFn>(dlsym(RTLD_DEFAULT, "_ZN7Desktop10focusStateEv"));
        focusMonitorFn    = reinterpret_cast<FocusMonitorFn>(dlsym(RTLD_DEFAULT, "_ZN7Desktop11CFocusState7monitorEv"));
        monLogicalBoxFn   = reinterpret_cast<MonitorBoxFn>(dlsym(RTLD_DEFAULT, "_ZNK7Monitor8CMonitor10logicalBoxEv"));
        monUsableBoxFn    = reinterpret_cast<MonitorBoxFn>(dlsym(RTLD_DEFAULT, "_ZNK7Monitor8CMonitor23logicalBoxMinusReservedEv"));
        hitTesterCtorFn   = reinterpret_cast<HitTesterCtorFn>(dlsym(RTLD_DEFAULT, "_ZN7Desktop14CViewHitTesterC1ERKNS_17IViewStateTrackerE"));
        windowAtFn        = reinterpret_cast<WindowAtFn>(dlsym(RTLD_DEFAULT, "_ZNK7Desktop14CViewHitTester8windowAtERKN9Hyprutils4Math8Vector2DEtNS1_6Memory14CSharedPointerINS_4View7CWindowEEE"));
        isFloatingFn      = reinterpret_cast<IsFloatingFn>(dlsym(RTLD_DEFAULT, "_ZNK7Desktop4View7CWindow10isFloatingEv"));
        windowBoxFn       = reinterpret_cast<WindowBoxFn>(dlsym(RTLD_DEFAULT, "_ZN7Desktop4View7CWindow19getWindowBoxUnifiedEm"));
        sessionLockMgr    = reinterpret_cast<const CUniquePointer<char>*>(dlsym(RTLD_DEFAULT, "g_pSessionLockManager"));
        sessionLockedFn   = reinterpret_cast<SessionLockedFn>(dlsym(RTLD_DEFAULT, "_ZN19CSessionLockManager15isSessionLockedEv"));
        renderer          = reinterpret_cast<const CUniquePointer<char>*>(dlsym(RTLD_DEFAULT, "g_pHyprRenderer"));
        setCursorHiddenFn = reinterpret_cast<SetCursorHiddenFn>(dlsym(RTLD_DEFAULT, "_ZN6Render13IHyprRenderer15setCursorHiddenEb"));
    }

    bool isDragging() {
        resolve();
        if (!layoutMgr || !dragCtrlFn || !dragModeFn) return false;
        void* mgr = layoutMgr->get();
        if (!mgr) return false;
        const auto* ctrlUp = dragCtrlFn(mgr);
        void* ctrl = ctrlUp ? ctrlUp->get() : nullptr;
        return ctrl && dragModeFn(ctrl) != MBIND_INVALID;
    }

    void endDrag() {
        resolve();
        if (!layoutMgr || !endDragFn) return;
        if (void* mgr = layoutMgr->get())
            endDragFn(mgr);
    }

    void setCursorHidden(bool hidden) {
        resolve();
        if (!renderer || !setCursorHiddenFn) return;
        if (void* r = renderer->get())
            setCursorHiddenFn(r, hidden);
    }

    bool isFloatingWindowDecoration(const Vector2D& normPos) {
        resolve();
        if (!viewStateFn || !focusStateFn || !focusMonitorFn || !monLogicalBoxFn ||
            !monUsableBoxFn || !hitTesterCtorFn || !windowAtFn || !isFloatingFn || !windowBoxFn)
            return false;
        if (sessionLockMgr && sessionLockedFn) {
            if (void* lock = sessionLockMgr->get(); lock && sessionLockedFn(lock))
                return false;
        }
        auto focus = focusStateFn();
        if (!focus) return false;
        auto mon = focusMonitorFn(focus.get());
        if (!mon) return false;
        const CBox monBox = monLogicalBoxFn(mon.get());
        if (monBox.w <= 0 || monBox.h <= 0) return false;
        const Vector2D globalPos{monBox.x + normPos.x * monBox.w, monBox.y + normPos.y * monBox.h};
        const CBox usable = monUsableBoxFn(mon.get());
        if (!usable.containsPoint(globalPos)) return false;
        const auto* viewUp = viewStateFn();
        const void* tracker = viewUp ? viewUp->get() : nullptr;
        if (!tracker) return false;
        alignas(16) unsigned char hitTesterBuf[64]{};
        hitTesterCtorFn(hitTesterBuf, tracker);
        const uint16_t props = PROP_RESERVED_EXT | PROP_INPUT_EXT | PROP_ALLOW_FLOAT;
        auto win = windowAtFn(hitTesterBuf, globalPos, props, CSharedPointer<char>{});
        if (!win || !isFloatingFn(win.get())) return false;
        const CBox clientBox = windowBoxFn(win.get(), PROP_WINDOW_ONLY);
        return clientBox.w > 0 && clientBox.h > 0 && !clientBox.containsPoint(globalPos);
    }
};

uint32_t nowMs() {
    timespec ts{};
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return uint32_t(uint64_t(ts.tv_sec) * 1000 + ts.tv_nsec / 1000000);
}

bool readAll(int fd, void* data, size_t len) {
    for (size_t pos = 0; pos < len;) {
        auto n = recv(fd, static_cast<char*>(data) + pos, len - pos, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        pos += n;
    }
    return true;
}
bool receive(int fd, Header& h, Fd* out, size_t expected) {
    alignas(cmsghdr) char control[CMSG_SPACE(8 * sizeof(int))]{};
    iovec iov{&h, sizeof(h)};
    msghdr msg{};
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control;
    msg.msg_controllen = sizeof(control);
    auto n = recvmsg(fd, &msg, MSG_CMSG_CLOEXEC | MSG_WAITALL);
    if (n <= 0) return false;
    size_t count = 0;
    for (auto p = CMSG_FIRSTHDR(&msg); p; p = CMSG_NXTHDR(&msg,p)) {
        if (p->cmsg_level != SOL_SOCKET || p->cmsg_type != SCM_RIGHTS) continue;
        auto fds = reinterpret_cast<int*>(CMSG_DATA(p));
        for (size_t i=0; i < (p->cmsg_len - CMSG_LEN(0))/sizeof(int); ++i) {
            if (count < expected) out[count].set(fds[i]);
            else close(fds[i]);
            ++count;
        }
    }
    return n == sizeof(h) && !(msg.msg_flags & MSG_CTRUNC) && count &&
           (h.kind == 200 ? h.bytes == count * sizeof(BufferInfo) && count <= expected : count == expected);
}

int gpuFence() {
    static const auto create = (PFNEGLCREATESYNCKHRPROC)eglGetProcAddress("eglCreateSyncKHR");
    static const auto destroy = (PFNEGLDESTROYSYNCKHRPROC)eglGetProcAddress("eglDestroySyncKHR");
    static const auto dupFence = (PFNEGLDUPNATIVEFENCEFDANDROIDPROC)eglGetProcAddress("eglDupNativeFenceFDANDROID");
    auto d = eglGetCurrentDisplay();
    if (d && create && destroy && dupFence) {
        if (auto sync = create(d, EGL_SYNC_NATIVE_FENCE_ANDROID, nullptr)) {
            glFlush();
            int fd = dupFence(d, sync);
            destroy(d, sync);
            if (fd >= 0) return fd;
        }
    }
    glFinish();
    return -1;
}

struct Buffer final : IBuffer {
    Fd fd;
    SDMABUFAttrs attrs;
    uint64_t last = 0;
    Buffer(int n, const BufferInfo& b) {
        fd.set(n);
        size = attrs.size = Vector2D{double(b.width),double(b.height)};
        attrs.success = true;
        attrs.format = DRM_FORMAT_XBGR8888;
        attrs.modifier = b.modifier;
        attrs.fds[0] = n;
        attrs.offsets[0] = b.offset;
        attrs.strides[0] = b.stride;
        opaque = true;
    }
    ~Buffer() override { events.destroy.emit(); }
    eBufferCapability caps() override { return BUFFER_CAPABILITY_NONE; }
    eBufferType type() override { return BUFFER_TYPE_DMABUF; }
    void update(const CRegion&) override {}
    bool isSynchronous() override { return false; }
    bool good() override { return fd.fd >= 0; }
    SDMABUFAttrs dmabuf() override { return attrs; }
};

template<typename T> struct Device final : T {
    std::string name;
    Device(const char* s) : name(s) {}
    const std::string& getName() override { return name; }
};

struct Tool final : ITabletTool {
    std::string name;
    Tool(const char* s, eTabletToolType kind, uint64_t number) : name(s) {
        type = kind;
        serial = id = number;
        capabilities = AQ_TABLET_TOOL_CAPABILITY_TILT | AQ_TABLET_TOOL_CAPABILITY_PRESSURE | AQ_TABLET_TOOL_CAPABILITY_DISTANCE;
    }
    const std::string& getName() override { return name; }
};

// The Portal Stylus: Android's pen as a tablet tool. The host sends absolute
// pen state; the transitions (proximity, tip, buttons) are derived here, so a
// lost host event can never leave the pen stuck down. Leaving proximity waits
// briefly: Android reports the pen out of range just before it touches down
// and after it lifts. Same state machine as Portal's KWin backend.
struct Stylus {
    Ref<ITablet> tablet = makeShared<Device<ITablet>>("Portal Stylus");
    Ref<ITabletTool> pen = makeShared<Tool>("Portal Stylus Pen", ITabletTool::AQ_TABLET_TOOL_TYPE_PEN, 1);
    Ref<ITabletTool> eraser = makeShared<Tool>("Portal Stylus Eraser", ITabletTool::AQ_TABLET_TOOL_TYPE_ERASER, 2);
    Fd leaveTimer;
    bool near = false, down = false, eraserActive = false;
    uint32_t buttons = 0;
    Vector2D pos, tilt;
    double distance = 0;

    Ref<ITabletTool> active() { return eraserActive ? eraser : pen; }
    void arm(bool on) {
        itimerspec t{};
        if (on) t.it_value.tv_nsec = 50 * 1000000;
        if (leaveTimer.fd >= 0) timerfd_settime(leaveTimer.fd, 0, &t, nullptr);
    }
    void axis(uint32_t time, double pressure) {
        tablet->events.axis.emit(ITablet::SAxisEvent{.tool=active(), .timeMs=time,
            .updatedAxes=AQ_TABLET_TOOL_AXIS_X | AQ_TABLET_TOOL_AXIS_Y | AQ_TABLET_TOOL_AXIS_PRESSURE |
                AQ_TABLET_TOOL_AXIS_DISTANCE | AQ_TABLET_TOOL_AXIS_TILT_X | AQ_TABLET_TOOL_AXIS_TILT_Y,
            .absolute=pos, .tilt=tilt, .pressure=pressure, .distance=distance});
    }
    void setButtons(uint32_t time, uint32_t next) {
        const uint32_t changed = next ^ buttons;
        buttons = next;
        if (changed & TOOL_BUTTON1)
            tablet->events.button.emit(ITablet::SButtonEvent{.tool=active(), .timeMs=time, .button=BTN_STYLUS_CODE, .down=bool(next & TOOL_BUTTON1)});
        if (changed & TOOL_BUTTON2)
            tablet->events.button.emit(ITablet::SButtonEvent{.tool=active(), .timeMs=time, .button=BTN_STYLUS2_CODE, .down=bool(next & TOOL_BUTTON2)});
    }
    void leave(uint32_t time) {
        arm(false);
        if (!near) return;
        if (down) {
            down = false;
            tablet->events.tip.emit(ITablet::STipEvent{.tool=active(), .timeMs=time, .absolute=pos, .down=false});
        }
        setButtons(time, 0);
        near = false;
        tablet->events.proximity.emit(ITablet::SProximityEvent{.tool=active(), .timeMs=time, .absolute=pos, .in=false});
    }
    void state(uint32_t time, Vector2D position, double pressure, uint32_t flags) {
        const bool tip = flags & TOOL_TIP_DOWN;
        const bool inRange = tip || (flags & TOOL_IN_PROXIMITY);
        const bool isEraser = flags & TOOL_ERASER;
        if (!inRange) {
            if (near) {
                // Lift the tip and release buttons now; leave proximity later
                // unless the pen comes straight back.
                state(time, pos, 0, TOOL_IN_PROXIMITY | (eraserActive ? TOOL_ERASER : 0));
                arm(true);
            }
            return;
        }
        arm(false);
        // Flipping the pen is a different tool: the old one leaves first.
        if (near && isEraser != eraserActive) leave(time);
        pos = position;
        if (!tip) pressure = 0;
        if (!near) {
            near = true;
            eraserActive = isEraser;
            tablet->events.proximity.emit(ITablet::SProximityEvent{.tool=active(), .timeMs=time, .absolute=pos, .in=true});
        }
        axis(time, pressure);
        if (tip != down) {
            down = tip;
            tablet->events.tip.emit(ITablet::STipEvent{.tool=active(), .timeMs=time, .absolute=pos, .down=tip});
        }
        setButtons(time, flags & (TOOL_BUTTON1 | TOOL_BUTTON2));
    }
};

struct Backend;
struct Output final : IOutput {
    Backend* owner;
    Output(Backend* p) : owner(p) { name = outputName(); description = "Portal display"; }
    ~Output() override { events.destroy.emit(); }
    bool test() override { return true; }
    bool commit() override;
    Ref<IBackendImplementation> getBackend() override;
    std::vector<SDRMFormat> getRenderFormats() override;
    void scheduleFrame(const scheduleFrameReason) override;
    bool pendingPageFlip() override { return false; }
    bool pendingIdleFrame() override { return needsFrame; }
};

struct Backend final : IBackendImplementation {
    CWeakPointer<Backend> self;
    CWeakPointer<CBackend> parent;
    Ref<Output> output;
    Ref<IKeyboard> keyboard = makeShared<Device<IKeyboard>>("Portal Keyboard");
    Ref<IPointer> pointer = makeShared<Device<IPointer>>("Portal Pointer");
    Ref<ITouch> touch = makeShared<Device<ITouch>>("Portal Touch");
    Stylus stylus;
    Fd control, drm, poller, damage, channels[5];
    uint32_t* index = nullptr;
    std::vector<Ref<Buffer>> buffers;
    Ref<Buffer> selected;
    uint64_t frame = 0;
    uint32_t refresh = 60000;
    std::optional<uint32_t> eventTime;
    // Logical px per buffer px for finger scrolling (the session's scale).
    double scrollScale = 1;
    std::set<uint32_t> keys, buttons, contacts;
    std::optional<int> decoTouchId, clientDragTouchId;
    bool touchFramePending = false;
    Vector2D size;
    uint32_t displayTransform = 0;
    bool connected = false, announced = false, drawn = false;
    bool pointerCaptured = false, hasLastPointer = false;
    Vector2D lastPointer;
    RuleWorker ruleWorker;
    timespec scaleStamp{};
    uint32_t scaleChecked = 0;
    PointerLockProbe pointerLock;
    TouchDragProbe touchDrag;
    Backend(Ref<CBackend> p) : parent(p) {}
    ~Backend() override { if (index) munmap(index, sizeof(uint32_t)); }
    Vector2D uprightSize() const {
        return (displayTransform == 1 || displayTransform == 3) ? Vector2D{size.y, size.x} : size;
    }
    void applyTransform(uint32_t next, bool forceIpc = false) {
        next &= 3;
        const bool changed = next != displayTransform;
        displayTransform = next;
        writeTransformState(displayTransform);
        if (announced && (changed || forceIpc))
            requestRule();
    }
    void requestRule() {
        ruleWorker.request({unsigned(size.x), unsigned(size.y), refresh, displayTransform});
    }
    // The scale helper publishes the scale of the screen Portal is on, which
    // changes when the desktop moves to a monitor and back.
    void followScale() {
        const auto now = nowMs();
        if (scaleChecked && now - scaleChecked < 1000) return;
        scaleChecked = now ? now : 1;
        auto runtime = getenv("XDG_RUNTIME_DIR");
        if (!runtime || !*runtime) return;
        const auto path = std::string(runtime) + "/portal-hyprland-scale";
        struct stat info{};
        if (stat(path.c_str(), &info) ||
            (info.st_mtim.tv_sec == scaleStamp.tv_sec && info.st_mtim.tv_nsec == scaleStamp.tv_nsec)) return;
        scaleStamp = info.st_mtim;
        if (FILE* f = fopen(path.c_str(), "rb")) {
            double scale = 0;
            if (fscanf(f, "%lf", &scale) == 1 && scale >= 0.5 && scale <= 5) scrollScale = 1 / scale;
            fclose(f);
        }
    }
    void sendConsumerVar(uint32_t var, uint32_t value) {
        if (!connected || channels[2].fd < 0) return;
        OutputWire out{{DATA_MSG_OUTPUT_EVENT, 20}, OUTPUT_SET_CONSUMER_VAR, var, value, 0, 0};
        send(channels[2].fd, &out, sizeof(out), MSG_NOSIGNAL);
    }
    void syncPointerCapture() {
        if (!connected) return;
        const bool want = pointerLock.isLocked();
        if (want != pointerCaptured) {
            pointerCaptured = want;
            sendConsumerVar(CONSUMER_VAR_CAPTURE_MOUSE, want ? 1u : 0u);
        }
    }
    // Hyprland requests this slot for non-DRM backends. No wl_display is opened.
    eBackendType type() override { return AQ_BACKEND_WAYLAND; }
    int drmFD() override { return drm.fd; }
    int drmRenderNodeFD() override { return drm.fd; }
    uint32_t capabilities() override { return AQ_BACKEND_CAPABILITY_POINTER; }
    Ref<IAllocator> preferredAllocator() override { return parent->primaryAllocator; }
    std::vector<Ref<IAllocator>> getAllocators() override { return {preferredAllocator()}; }
    CWeakPointer<IBackendImplementation> getPrimary() override { return self; }
    bool createOutput(const std::string&) override { return false; }
    std::vector<SDRMFormat> getRenderFormats() override {
        return {{.drmFormat=DRM_FORMAT_ABGR8888, .modifiers={DRM_FORMAT_MOD_LINEAR}},
                {.drmFormat=DRM_FORMAT_XBGR8888, .modifiers={DRM_FORMAT_MOD_LINEAR}},
                {.drmFormat=DRM_FORMAT_ARGB8888, .modifiers={DRM_FORMAT_MOD_LINEAR}},
                {.drmFormat=DRM_FORMAT_XRGB8888, .modifiers={DRM_FORMAT_MOD_LINEAR}}};
    }
    std::vector<SDRMFormat> getCursorFormats() override { return getRenderFormats(); }
    bool watch(int fd) {
        epoll_event e{};
        e.events = EPOLLIN;
        e.data.fd = fd;
        return epoll_ctl(poller.fd, EPOLL_CTL_ADD, fd, &e) == 0;
    }
    bool pickup() {
        Header h{9,0};
        return send(control.fd, &h, sizeof(h), MSG_NOSIGNAL) == sizeof(h);
    }
    void hint() {
        if (damage.fd >= 0) send(damage.fd, "D", 1, MSG_NOSIGNAL);
    }
    bool start() override {
        drm.set(open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC));
        poller.set(epoll_create1(EPOLL_CLOEXEC));
        control.set(socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0));
        stylus.leaveTimer.set(timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC));
        if (auto s = getenv("PORTAL_DESKTOP_SCALE"); s && atof(s) >= 0.5 && atof(s) <= 5)
            scrollScale = 1 / atof(s);
        sockaddr_un addr{.sun_family=AF_UNIX};
        auto path = getenv("ANLAND_SOCKET");
        if (!path || strlen(path) >= sizeof(addr.sun_path) || drm.fd < 0) return false;
        strcpy(addr.sun_path,path);
        if (connect(control.fd,(sockaddr*)&addr,sizeof(addr))) return false;
        timeval timeout{2,0};
        setsockopt(control.fd,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof(timeout));
        Header h{2,0};
        Screen screen{};
        if (send(control.fd,&h,sizeof(h),MSG_NOSIGNAL) != sizeof(h) || !readAll(control.fd,&h,sizeof(h)) ||
            h.kind != 7 || h.bytes != sizeof(screen) || !readAll(control.fd,&screen,sizeof(screen))) return false;
        if (screen.refresh) refresh = screen.refresh;
        damage.set(socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0));
        strcpy(addr.sun_path,"/tmp/anland/damage.sock");
        if (connect(damage.fd,(sockaddr*)&addr,sizeof(addr))) damage.set();
        fprintf(stderr,"Portal Anland: connected %ux%u @ %u mHz\n",screen.width,screen.height,refresh);
        return watch(control.fd) && (stylus.leaveTimer.fd < 0 || watch(stylus.leaveTimer.fd)) && pickup();
    }
    std::vector<Ref<SPollFD>> pollFDs() override {
        if (poller.fd < 0) return {};
        return {makeShared<SPollFD>(poller.fd, [this]() { dispatchEvents(); })};
    }
    void onReady() override {
        output = makeShared<Output>(this);
        output->swapchain = CSwapchain::create(parent->primaryAllocator,self.lock());
    }
    // The mode Hyprland takes at startup, and the one its rule then names.
    void publishMode() {
        auto mode = makeShared<SOutputMode>(SOutputMode{.pixelSize=size,.refreshRate=refresh,.preferred=true});
        output->modes = {mode};
    }
    bool attach() {
        Header h{};
        if (!receive(control.fd,h,channels,5) || h.kind != 10) return false;
        auto ptr = mmap(nullptr,sizeof(uint32_t),PROT_READ,MAP_SHARED,channels[3].fd,0);
        if (ptr == MAP_FAILED) return false;
        index = static_cast<uint32_t*>(ptr);
        Fd fds[8];
        BufferInfo info[8]{};
        timeval timeout{2,0};
        setsockopt(channels[2].fd,SOL_SOCKET,SO_RCVTIMEO,&timeout,sizeof(timeout));
        if (!receive(channels[2].fd,h,fds,8) || h.kind != 200 || !readAll(channels[2].fd,info,h.bytes)) return false;
        for (unsigned i=0; i<h.bytes/sizeof(BufferInfo); ++i) {
            const auto& b = info[i];
            if (!b.width || !b.height || b.format != 1 || b.stride < b.width*4 || b.width != info[0].width || b.height != info[0].height) return false;
            buffers.push_back(makeShared<Buffer>(fds[i].fd,b));
            fds[i].fd = -1;
        }
        if (!watch(channels[0].fd) || !watch(channels[2].fd)) return false;
        // The consumer writes INPUT_DISPLAY_TRANSFORM right after the buffer
        // set. Take it before announcing or updating the output mode so
        // Hyprland applies the pre-rotation together with the new buffers.
        const uint32_t previousTransform = displayTransform;
        {
            pollfd pfd{.fd = channels[2].fd, .events = POLLIN};
            if (poll(&pfd, 1, 50) > 0 && (pfd.revents & POLLIN)) {
                Input e{};
                if (recv(channels[2].fd, &e, sizeof(e), MSG_PEEK | MSG_DONTWAIT) == sizeof(e) &&
                    e.header.kind == 102 && e.header.bytes == 20 && e.type == INPUT_DISPLAY_TRANSFORM &&
                    readAll(channels[2].fd, &e, sizeof(e))) {
                    displayTransform = e.a & 3;
                    writeTransformState(displayTransform);
                }
            }
        }
        const auto previous = size;
        size = buffers[0]->size;
        connected = true;
        scaleChecked = 0;
        if (!announced) {
            publishMode();
            announced = true;
            parent->events.newOutput.emit(output);
            parent->events.newKeyboard.emit(keyboard);
            parent->events.newPointer.emit(pointer);
            parent->events.newTouch.emit(touch);
            parent->events.newTablet.emit(stylus.tablet);
            parent->events.newTabletTool.emit(stylus.pen);
            parent->events.newTabletTool.emit(stylus.eraser);
            if (displayTransform != 0)
                requestRule();
        } else {
            if (size != previous)
                publishMode();
            if (size != previous || displayTransform != previousTransform)
                requestRule();
        }
        syncPointerCapture();
        // New buffers hold nothing yet (age 0): repaint all of them.
        output->needsFrame = true;
        output->events.needsFrame.emit();
        hint();
        fprintf(stderr,"Portal Anland: %zu buffers %dx%d transform=%u\n",buffers.size(),int(size.x),int(size.y),displayTransform);
        return true;
    }
    void detach() {
        const auto time = nowMs();
        stylus.leave(time);
        if (decoTouchId) {
            decoTouchId.reset();
            pointer->events.button.emit(IPointer::SButtonEvent{time, BTN_LEFT_CODE, false});
            pointer->events.frame.emit();
            touchDrag.setCursorHidden(true);
        }
        if (clientDragTouchId) {
            clientDragTouchId.reset();
            if (touchDrag.isDragging()) touchDrag.endDrag();
        }
        for (auto id : contacts) touch->events.cancel.emit(ITouch::SCancelEvent{time,int(id)});
        for (auto key : keys) keyboard->events.key.emit(IKeyboard::SKeyEvent{time,key,false});
        for (auto b : buttons) pointer->events.button.emit(IPointer::SButtonEvent{time,b,false});
        if (!contacts.empty()) touch->events.frame.emit();
        if (!buttons.empty()) pointer->events.frame.emit();
        contacts.clear(); keys.clear(); buttons.clear();
        touchFramePending = false;
        eventTime.reset();
        pointerCaptured = false;
        hasLastPointer = false;
        if (index) munmap(index,sizeof(uint32_t));
        index = nullptr;
        selected.reset();
        buffers.clear();
        for (auto& f : channels) f.set();
        connected = false;
        pickup();
    }
    // An INPUT_EVENT_TIME stamps the timed event written right after it.
    uint32_t takeTime() {
        const auto time = eventTime.value_or(nowMs());
        eventTime.reset();
        return time;
    }
    bool inputs() {
        followScale();
        for (int limit = 0; limit < 512; ++limit) {
            Input e{};
            auto n = recv(channels[2].fd,&e,sizeof(e),MSG_PEEK | MSG_DONTWAIT);
            if (n < 0 && (errno == EAGAIN || errno == EINTR)) return true;
            if (n <= 0 || !readAll(channels[2].fd,&e,sizeof(e)) || e.header.kind != 102 || e.header.bytes != 20) return false;
            auto [a,b,c,d] = std::array{e.a,e.b,e.c,e.d};
            auto f = [](uint32_t v){ return std::bit_cast<float>(v); };
            switch (e.type) {
                case INPUT_EVENT_TIME:
                    eventTime = uint32_t((uint64_t(a) | (uint64_t(b)<<32))/1000000);
                    break;
                case INPUT_TOUCH: {
                    const auto now = takeTime();
                    const int id = int(d);
                    Vector2D pos = Vector2D{f(b),f(c)}/uprightSize();
                    if (!a) {
                        if (decoTouchId) break;
                        if (contacts.empty() && !pointerCaptured && buttons.empty()) {
                            if (touchDrag.isFloatingWindowDecoration(pos)) {
                                decoTouchId = id;
                                pointer->events.warp.emit(IPointer::SWarpEvent{now, pos, {}});
                                pointer->events.frame.emit();
                                pointer->events.button.emit(IPointer::SButtonEvent{now, BTN_LEFT_CODE, true});
                                pointer->events.frame.emit();
                                touchDrag.setCursorHidden(true);
                                break;
                            }
                            pointer->events.warp.emit(IPointer::SWarpEvent{now, pos, {}});
                            pointer->events.frame.emit();
                        }
                        contacts.insert(d);
                        touchFramePending = true;
                        touch->events.down.emit(ITouch::SDownEvent{now, id, pos});
                        if (!pointerCaptured && buttons.empty() && !clientDragTouchId && touchDrag.isDragging())
                            clientDragTouchId = id;
                    } else if (a == 1) {
                        if (decoTouchId) {
                            if (id == *decoTouchId) {
                                decoTouchId.reset();
                                pointer->events.button.emit(IPointer::SButtonEvent{now, BTN_LEFT_CODE, false});
                                pointer->events.frame.emit();
                                touchDrag.setCursorHidden(true);
                            }
                            break;
                        }
                        contacts.erase(d);
                        touchFramePending = true;
                        touch->events.up.emit(ITouch::SUpEvent{now, id});
                        if (clientDragTouchId && id == *clientDragTouchId) {
                            clientDragTouchId.reset();
                            if (touchDrag.isDragging()) touchDrag.endDrag();
                            touchDrag.setCursorHidden(true);
                        }
                    } else {
                        if (decoTouchId) {
                            if (id == *decoTouchId) {
                                pointer->events.warp.emit(IPointer::SWarpEvent{now, pos, {}});
                                pointer->events.frame.emit();
                                touchDrag.setCursorHidden(true);
                            }
                            break;
                        }
                        touchFramePending = true;
                        touch->events.move.emit(ITouch::SMotionEvent{now, id, pos});
                        if (!pointerCaptured && buttons.empty() && touchDrag.isDragging()) {
                            if (!clientDragTouchId) clientDragTouchId = id;
                            if (*clientDragTouchId == id) {
                                pointer->events.warp.emit(IPointer::SWarpEvent{now, pos, {}});
                                pointer->events.frame.emit();
                                touchDrag.setCursorHidden(true);
                            }
                        }
                    }
                    break;
                }
                case INPUT_TOUCH_FRAME:
                    if (touchFramePending) {
                        touchFramePending = false;
                        touch->events.frame.emit();
                    }
                    break;
                case INPUT_KEY: {
                    const auto now = takeTime();
                    if (a == 0) keys.insert(b); else keys.erase(b);
                    keyboard->events.key.emit(IKeyboard::SKeyEvent{now,b,a == 0});
                    break;
                }
                case INPUT_POINTER_MOTION: {
                    const auto now = takeTime();
                    const Vector2D pos{f(a), f(b)}, delta{f(c), f(d)};
                    if (pointerCaptured || (hasLastPointer && pos == lastPointer && (delta.x != 0.0 || delta.y != 0.0))) {
                        pointer->events.move.emit(IPointer::SMoveEvent{now, delta * scrollScale, delta});
                    } else {
                        lastPointer = pos;
                        hasLastPointer = true;
                        // Coordinates from Android are already in upright
                        // output space; pass an empty output so Hyprland does
                        // not apply monitor->transform a second time.
                        pointer->events.warp.emit(IPointer::SWarpEvent{now, pos / uprightSize(), {}});
                    }
                    pointer->events.frame.emit();
                    break;
                }
                case INPUT_POINTER_BUTTON: {
                    const auto now = takeTime();
                    if (b) buttons.insert(a); else buttons.erase(a);
                    pointer->events.button.emit(IPointer::SButtonEvent{now,a,b != 0});
                    pointer->events.frame.emit();
                    break;
                }
                case INPUT_POINTER_AXIS:
                    // Whole wheel clicks: 15 degrees and 120 high-resolution units each.
                    pointer->events.axis.emit(IPointer::SAxisEvent{.timeMs=takeTime(),.axis=static_cast<IPointer::ePointerAxis>(a),
                        .source=IPointer::AQ_POINTER_AXIS_SOURCE_WHEEL,.delta=15.0*f(b),.discrete=120.0*int32_t(c)});
                    pointer->events.frame.emit();
                    break;
                case INPUT_AXIS_FINGER: case INPUT_AXIS_STOP:
                    // Buffer px of finger travel; a zero value ends the scroll.
                    pointer->events.axis.emit(IPointer::SAxisEvent{.timeMs=takeTime(),.axis=static_cast<IPointer::ePointerAxis>(a),
                        .source=IPointer::AQ_POINTER_AXIS_SOURCE_FINGER,.delta=e.type==INPUT_AXIS_STOP ? 0.0 : f(b)*scrollScale});
                    pointer->events.frame.emit();
                    break;
                case INPUT_TABLET_AXES:
                    stylus.tilt = {f(a), f(b)};
                    stylus.distance = std::clamp(double(f(c)), 0.0, 1.0);
                    break;
                case INPUT_TABLET_TOOL: {
                    const auto pressure = std::isfinite(f(c)) ? std::clamp(double(f(c)), 0.0, 1.0) : 0.0;
                    stylus.state(takeTime(), Vector2D{f(a),f(b)}/uprightSize(), pressure, d);
                    break;
                }
                case INPUT_PINCH: {
                    const auto now = takeTime();
                    if (a==0) pointer->events.pinchBegin.emit(IPointer::SPinchBeginEvent{now,2});
                    else if (a==1) pointer->events.pinchUpdate.emit(IPointer::SPinchUpdateEvent{.timeMs=now,.fingers=2,.scale=f(b)});
                    else pointer->events.pinchEnd.emit(IPointer::SPinchEndEvent{now,a==3});
                    break;
                }
                case INPUT_DISPLAY_REFRESH:
                    if (a && a != refresh) {
                        refresh = a;
                        publishMode();
                        requestRule();
                    }
                    break;
                case INPUT_DISPLAY_TRANSFORM:
                    applyTransform(a);
                    break;
                case INPUT_CLIPBOARD: {
                    // The clipboard bridge carries these; drain to keep framed.
                    if (a > 16777216) return false;
                    std::string payload(a,0);
                    if (!readAll(channels[2].fd,payload.data(),a)) return false;
                    break;
                }
                case INPUT_TEXT: {
                    // Fallback when no input-method-v2 context is focused
                    // (terminals, X11 clients): emit evdev keys for ASCII.
                    if (a > 16777216) return false;
                    std::string payload(a,0);
                    if (!readAll(channels[2].fd,payload.data(),a)) return false;
                    const auto now = nowMs();
                    for (unsigned char ch : payload) {
                        uint32_t code = 0;
                        bool shift = false;
                        if (!asciiToEvdev(ch, code, shift)) continue;
                        const bool shiftEdge = shift && !keys.count(42);
                        if (shiftEdge) keyboard->events.key.emit(IKeyboard::SKeyEvent{now, 42, true});
                        keyboard->events.key.emit(IKeyboard::SKeyEvent{now, code, true});
                        keyboard->events.key.emit(IKeyboard::SKeyEvent{now, code, false});
                        if (shiftEdge) keyboard->events.key.emit(IKeyboard::SKeyEvent{now, 42, false});
                    }
                    break;
                }
            }
        }
        return true;
    }
    bool render() {
        uint64_t count;
        if (read(channels[0].fd,&count,sizeof(count)) != sizeof(count)) return false;
        auto slot = __atomic_load_n(index,__ATOMIC_ACQUIRE);
        if (slot >= buffers.size()) return false;
        drawn = false;
        if (output->needsFrame) {
            // Hyprland renders and commits inside the frame event. needsFrame
            // stays set until a commit takes the buffer, so a frame without
            // damage still repaints new buffers.
            selected = buffers[slot];
            output->events.frame.emit();
            if (drawn) selected->last = ++frame;
            selected.reset();
        }
        uint8_t status = drawn ? 0 : 1;
        Fd fence;
        if (drawn) fence.set(gpuFence());
        iovec part{&status,1};
        msghdr msg{};
        msg.msg_iov = &part;
        msg.msg_iovlen = 1;
        alignas(cmsghdr) char ancillary[CMSG_SPACE(sizeof(int))]{};
        if (fence.fd >= 0) {
            msg.msg_control = ancillary;
            msg.msg_controllen = sizeof(ancillary);
            auto p = CMSG_FIRSTHDR(&msg);
            p->cmsg_level = SOL_SOCKET;
            p->cmsg_type = SCM_RIGHTS;
            p->cmsg_len = CMSG_LEN(sizeof(int));
            memcpy(CMSG_DATA(p),&fence.fd,sizeof(int));
        }
        if (sendmsg(channels[1].fd,&msg,MSG_NOSIGNAL) != 1) return false;
        if (drawn) {
            timespec when{};
            clock_gettime(CLOCK_MONOTONIC, &when);
            output->events.present.emit(IOutput::SPresentEvent{.presented=true,.when=&when,.seq=unsigned(frame),
                .refresh=int(1000000000000ull / std::max(refresh, 1000u)),.flags=IOutput::AQ_OUTPUT_PRESENT_VSYNC});
        }
        return true;
    }
    bool dispatchEvents() override {
        epoll_event events[8];
        auto n = epoll_wait(poller.fd,events,8,0);
        bool tick = false;
        for (int i=0; i<n; ++i) {
            auto fd = events[i].data.fd;
            if (fd == control.fd) {
                if (events[i].events & (EPOLLHUP | EPOLLERR)) {
                    epoll_ctl(poller.fd,EPOLL_CTL_DEL,control.fd,nullptr);
                    return false;
                }
                if (!attach()) { fprintf(stderr,"Portal Anland: attach failed (%d)\n",errno); detach(); return false; }
            } else if (fd == stylus.leaveTimer.fd) {
                uint64_t expired;
                if (read(fd,&expired,sizeof(expired)) == sizeof(expired)) stylus.leave(nowMs());
            } else if (fd == channels[0].fd) tick = true;
            else if (fd == channels[2].fd && (events[i].events & (EPOLLHUP | EPOLLERR))) { detach(); return true; }
        }
        if (connected && (!inputs() || (tick && !render()))) detach();
        else syncPointerCapture();
        return true;
    }
};

Ref<IBackendImplementation> Output::getBackend() { return owner->self.lock(); }
std::vector<SDRMFormat> Output::getRenderFormats() {
    return {{.drmFormat=DRM_FORMAT_XBGR8888,.modifiers={DRM_FORMAT_MOD_LINEAR}}};
}
void Output::scheduleFrame(const scheduleFrameReason) {
    // Every request wakes the host: an idle host sleeps with ticks disarmed.
    needsFrame = true;
    owner->hint();
}
bool Output::commit() {
    auto snap = state->snapshot();
    enabled = snap.state().enabled;
    if (owner->selected && snap.state().buffer == owner->selected) {
        owner->drawn = true;
        needsFrame = false;
    }
    events.commit.emit();
    state->consume(snap);
    return true;
}
}

Ref<IBackendImplementation> makeAnland(Ref<CBackend> parent) {
    auto impl = makeShared<Backend>(parent);
    impl->self = impl;
    return impl;
}
bool anlandChain(IBackendImplementation* impl, CSwapchain* chain, Ref<IBuffer>* out, int* age) {
    auto backend = dynamic_cast<Backend*>(impl);
    if (!backend || !backend->output || backend->output->swapchain.get() != chain) return false;
    if (out) {
        auto buf = backend->selected;
        if (age) *age = buf && buf->last ? int(backend->frame + 1 - buf->last) : 0;
        *out = buf;
    }
    return true;
}
