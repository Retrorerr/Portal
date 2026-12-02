package app.polarbear

import android.view.KeyEvent

/**
 * Keys that control the device rather than the desktop. They stay with
 * Android on every input route, so a keyboard's top row behaves the same
 * whether or not Portal's accessibility service is on: Portal's sound plays
 * through Android's volume, and the guest has no screen backlight to dim.
 * Media keys (play, next, previous) still go to the desktop while it has
 * the keyboard. The accessibility bridge keeps the same list
 * (`should_ignore_keycode` in accessibility.rs).
 */
internal object HardwareKeys {
    private const val KEYCODE_KEYBOARD_BACKLIGHT_DOWN = 305
    private const val KEYCODE_KEYBOARD_BACKLIGHT_UP = 306
    private const val KEYCODE_KEYBOARD_BACKLIGHT_TOGGLE = 307

    @JvmStatic
    fun staysWithAndroid(keyCode: Int): Boolean = when (keyCode) {
        KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN, KeyEvent.KEYCODE_VOLUME_MUTE,
        KeyEvent.KEYCODE_POWER, KeyEvent.KEYCODE_SLEEP, KeyEvent.KEYCODE_WAKEUP,
        KeyEvent.KEYCODE_BRIGHTNESS_DOWN, KeyEvent.KEYCODE_BRIGHTNESS_UP,
        KEYCODE_KEYBOARD_BACKLIGHT_DOWN, KEYCODE_KEYBOARD_BACKLIGHT_UP, KEYCODE_KEYBOARD_BACKLIGHT_TOGGLE,
        -> true
        else -> false
    }
}
