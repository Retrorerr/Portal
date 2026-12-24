/*
 * portal-wine-screen.exe WIDTH HEIGHT: tells a running Wine session that the
 * screen was turned and is now WIDTH x HEIGHT. Started by
 * assets/steam/compat/portal-wine-screen.py.
 *
 * Wine emulates display modes: the desktop keeps the size it had when the
 * game started, and as that size does not change with the screen, Wine leaves
 * its windows placed for the old one. A game started in portrait then shows
 * small in landscape, and partly off the screen after turning back.
 *
 * Built without a C runtime, so it starts quickly under translation:
 *   x86_64-w64-mingw32-gcc -Os -s -nostdlib -ffreestanding -mwindows \
 *     -e start -o portal-wine-screen.exe portal-wine-screen.c -luser32 -lkernel32
 */
#include <windows.h>

static BOOL CALLBACK place_again(HWND window, LPARAM unused)
{
    (void)unused;
    if (IsWindowVisible(window) && !IsIconic(window))
        SetWindowPos(window, NULL, 0, 0, 0, 0,
                     SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER |
                     SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_ASYNCWINDOWPOS);
    return TRUE;
}

/* The last number before *end, which moves to where the number begins. */
static DWORD number_before(const WCHAR *begin, const WCHAR **end)
{
    const WCHAR *at = *end;
    DWORD value = 0, unit = 1;

    while (at > begin && (at[-1] < '0' || at[-1] > '9')) at--;
    for (; at > begin && at[-1] >= '0' && at[-1] <= '9'; unit *= 10)
        value += (*--at - '0') * unit;
    *end = at;
    return value;
}

void start(void)
{
    const WCHAR *command = GetCommandLineW(), *end = command;
    static DEVMODEW mode;
    DWORD width, height;
    LONG result = DISP_CHANGE_SUCCESSFUL;

    while (*end) end++;
    height = number_before(command, &end);
    width = number_before(command, &end);

    /*
     * Only when the desktop is this same screen the other way round: a game
     * that chose a resolution keeps it. And only to landscape. Wine offers no
     * portrait size on a portrait screen, and a landscape desktop is shown
     * there in full, centred.
     */
    mode.dmSize = sizeof(mode);
    if (width > height && EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &mode) &&
        mode.dmPelsWidth == height && mode.dmPelsHeight == width) {
        mode.dmPelsWidth = width;
        mode.dmPelsHeight = height;
        mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
        result = ChangeDisplaySettingsExW(NULL, &mode, NULL, 0, NULL);
    }
    EnumWindows(place_again, 0);
    /* 1: Wine has not noticed the new screen yet, try again. */
    ExitProcess(result == DISP_CHANGE_SUCCESSFUL ? 0 : 1);
}
