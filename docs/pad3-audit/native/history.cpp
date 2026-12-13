#include <game-activity/GameActivityEvents.h>
#include <cassert>
#include <cstdlib>

static int arrays;
void operator delete[](void* p) noexcept {
    if (p) ++arrays;
    std::free(p);
}

int main() {
    GameActivityMotionEvent event{};
    GameActivityMotionEvent_destroy(&event);
    assert(arrays == 0);
    event.historySize = 2;
    event.historicalAxisValues = new float[2 * GAME_ACTIVITY_POINTER_INFO_AXIS_COUNT];
    event.historicalEventTimesMillis = new int64_t[2];
    event.historicalEventTimesNanos = new int64_t[2];
    GameActivityMotionEvent_destroy(&event);
    assert(arrays == 3);
}
