package app.polarbear;

import android.app.Activity;
import android.content.ComponentCallbacks;
import android.content.Context;
import android.content.res.Configuration;
import android.database.ContentObserver;
import android.graphics.Color;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.CompletionInfo;
import android.view.inputmethod.CorrectionInfo;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.view.inputmethod.InputMethodManager;
import android.hardware.input.InputManager;
import android.util.Log;
import android.view.InputDevice;
import android.widget.EditText;
import android.widget.FrameLayout;
import java.util.Arrays;
import java.util.regex.Pattern;

/**
 * A tiny editor used solely to give Android's IME an InputConnection while the native Wayland
 * surface remains the visible UI. All view access is serialized on the Activity UI thread. The
 * editor is one pixel, transparent, and marked not-important-for-accessibility so it cannot
 * steal pointer input or appear as a second control in the accessibility tree.
 */
public final class SoftKeyboardBridge {
    private static final String TAG = "LocalDesktopIme";
    // Chunks stay under the native queue's 64 KiB per-commit byte cap at any UTF-8 width.
    private static final int MAX_COMMIT_CHARS = 16 * 1024;
    private static final int MAX_MIRROR_CHARS = 4096;
    private static final long RESHOW_DELAY_MS = 150;
    private static final String OPLUS_HARD_KEYBOARD_AVAILABLE = "hard_keyboard_available";
    // Suggestions on: keyboards then compose the current word (shown in the guest as preedit)
    // and autocorrect it on commit instead of rewriting already committed text.
    private static final int INPUT_TYPE =
        InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
    private static boolean privateInput;
    private static boolean terminalInput;
    private static volatile long fieldGeneration;

    public static void privateField(Activity activity) { changeField(activity, true, false); }
    public static void ordinaryField(Activity activity) { changeField(activity, false, false); }
    public static void terminalField(Activity activity) { changeField(activity, true, true); }

    private static void changeField(Activity activity, boolean sensitive, boolean terminal) {
        final long generation = ++fieldGeneration;
        activity.runOnUiThread(() -> {
            if (generation != fieldGeneration) return;
            if (terminalInput && !terminal) fitTerminal(activity, null);
            terminalInput = terminal;
            privateInput = sensitive;
            if (editor != null && editorActivity == activity) editor.resetMirror(true);
        });
    }

    private static void fitTerminal(Activity activity, WindowInsets insets) {
        if (activity instanceof PortalActivity) {
            ((PortalActivity) activity).fitTerminalKeyboard(insets);
        }
    }

    private static BridgeEditText editor;
    private static Activity editorActivity;
    private static InputManager monitoredInputManager;
    private static InputManager.InputDeviceListener inputDeviceListener;
    private static Context configContext;

    static {
        System.loadLibrary("localdesktop");
    }

    private SoftKeyboardBridge() {}

    /** Monitor physical keyboard hotplug using Android's authoritative input-device API. */
    public static void startHardwareKeyboardMonitor(final Activity activity) {
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                InputManager manager =
                    (InputManager) activity.getSystemService(Context.INPUT_SERVICE);
                if (manager == null) {
                    nativeOnInputDevicesChanged(false, false);
                    return;
                }
                Context app = activity.getApplicationContext();
                if (configContext == null && app != null) {
                    configContext = app;
                    watchKeyboardFolding(app);
                }
                if (monitoredInputManager != manager || inputDeviceListener == null) {
                    if (monitoredInputManager != null && inputDeviceListener != null) {
                        monitoredInputManager.unregisterInputDeviceListener(inputDeviceListener);
                    }
                    inputDeviceListener = newInputDeviceListener();
                    monitoredInputManager = manager;
                    manager.registerInputDeviceListener(inputDeviceListener, null);
                }
                publishKeyboardState();
            }
        });
    }

    // The listeners below outlive the Activity that registered them, so they are made in static
    // context: an anonymous class made inside the Runnable above would keep that Runnable, and
    // through it the first Activity, alive for the life of the process.

    private static InputManager.InputDeviceListener newInputDeviceListener() {
        return new InputManager.InputDeviceListener() {
            @Override public void onInputDeviceAdded(int deviceId) { publishKeyboardState(); }
            @Override public void onInputDeviceRemoved(int deviceId) { publishKeyboardState(); }
            @Override public void onInputDeviceChanged(int deviceId) { publishKeyboardState(); }
        };
    }

    /**
     * Folding a folio keyboard away does not remove the device: Android marks the hard keyboard
     * hidden in the configuration, OxygenOS only in a global setting.
     */
    private static void watchKeyboardFolding(Context app) {
        app.registerComponentCallbacks(new ComponentCallbacks() {
            @Override
            public void onConfigurationChanged(Configuration newConfig) {
                publishKeyboardState();
            }

            @Override
            public void onLowMemory() {}
        });
        try {
            app.getContentResolver().registerContentObserver(
                Settings.Global.getUriFor(OPLUS_HARD_KEYBOARD_AVAILABLE),
                false,
                new ContentObserver(new Handler(Looper.getMainLooper())) {
                    @Override
                    public void onChange(boolean selfChange) {
                        publishKeyboardState();
                    }
                });
        } catch (Throwable error) {
            Log.w(TAG, "Cannot watch " + OPLUS_HARD_KEYBOARD_AVAILABLE, error);
        }
    }

    private static void publishKeyboardState() {
        boolean hasHw = hasPhysicalKeyboard();
        boolean hasDesktop = hasDesktopInput();
        Log.i(TAG, "publishKeyboardState: hasPhysicalKeyboard=" + hasHw + ", hasDesktopInput=" + hasDesktop);
        nativeOnInputDevicesChanged(hasHw, hasDesktop);
    }

    private static boolean hasPhysicalKeyboard() {
        return hasPhysicalKeyboard(monitoredInputManager, configContext);
    }

    /** Whether a keyboard is attached and ready to type on, also before the desktop's monitor starts. */
    public static boolean hasPhysicalKeyboard(Context context) {
        return hasPhysicalKeyboard((InputManager) context.getSystemService(Context.INPUT_SERVICE), context);
    }

    private static boolean hasPhysicalKeyboard(InputManager manager, Context context) {
        if (manager == null || isHardKeyboardHidden(context)) {
            return false;
        }
        for (int id : manager.getInputDeviceIds()) {
            InputDevice device = manager.getInputDevice(id);
            if (!isUsableExternal(device)) {
                continue;
            }
            boolean keyboardSource =
                (device.getSources() & InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD;
            if (keyboardSource && device.getKeyboardType() == InputDevice.KEYBOARD_TYPE_ALPHABETIC) {
                return true;
            }
        }
        return false;
    }

    /**
     * External, real and enabled. Android disables (rather than removes) some accessory
     * keyboards and touchpads while they are folded away; those cannot type.
     */
    private static boolean isUsableExternal(InputDevice device) {
        if (device == null || device.isVirtual() || !isExternal(device)) {
            return false;
        }
        if (Build.VERSION.SDK_INT >= 27) {
            try {
                return device.isEnabled();
            } catch (Throwable ignored) {
                // Hidden on some releases; treat the device as enabled.
            }
        }
        return true;
    }

    /** Public since Android 10. Before that it is hidden, and Android 9 may refuse the call. */
    private static boolean isExternal(InputDevice device) {
        try {
            return device.isExternal();
        } catch (LinkageError unavailable) {
            return true;
        }
    }

    /**
     * Android's own verdict that no hardware keyboard can be used (none attached, or a lid or
     * folio keyboard closed away); it then shows soft input itself, and so must Portal.
     */
    private static boolean isHardKeyboardHidden(Context context) {
        if (context == null) {
            return false;
        }
        Configuration config = context.getResources().getConfiguration();
        if (config != null && config.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_YES) {
            return true;
        }
        // OnePlus Pad folio folded behind the tablet (verified on the Pad 3, OxygenOS 16): the
        // keyboard stays connected, enabled and in the configuration; only this OEM setting
        // drops to 0 (1 while it is in typing position). Absent on other devices.
        try {
            String available = Settings.Global.getString(
                context.getContentResolver(), OPLUS_HARD_KEYBOARD_AVAILABLE);
            return "0".equals(available);
        } catch (Throwable ignored) {
            return false;
        }
    }

    private static boolean hasDesktopInput() {
        InputManager manager = monitoredInputManager;
        if (manager == null) {
            return false;
        }
        boolean keyboardHidden = isHardKeyboardHidden(configContext);
        for (int id : manager.getInputDeviceIds()) {
            InputDevice device = manager.getInputDevice(id);
            if (!isUsableExternal(device)) {
                continue;
            }
            int sources = device.getSources();
            boolean isAlphaKeyb = !keyboardHidden
                && (sources & InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD
                && device.getKeyboardType() == InputDevice.KEYBOARD_TYPE_ALPHABETIC;
            boolean isPointer = (sources & InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE
                || (sources & InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD;
            if (isAlphaKeyb || (isPointer && !isStylusCompanion(device))) {
                return true;
            }
        }
        return false;
    }

    /**
     * Bluetooth styluses such as the OnePlus Stylo 2 register an external "mouse" for their
     * buttons while paired. It is not desktop input, so it must not end tablet mode.
     */
    private static boolean isStylusCompanion(InputDevice device) {
        String name = device.getName();
        return name != null && STYLUS_NAME.matcher(name).find();
    }

    private static final Pattern STYLUS_NAME =
        Pattern.compile("\\b(stylus|stylo|pen)\\b", Pattern.CASE_INSENSITIVE);

    /** Show the IME on the Android UI thread without a timing-dependent sleep. */
    public static void show(final Activity activity) {
        Log.i(TAG, "SoftKeyboardBridge.show() called");
        if (activity == null || activity.isFinishing() || activity.isDestroyed()) {
            Log.w(TAG, "SoftKeyboardBridge.show() ignored: activity is null/finishing/destroyed");
            return;
        }
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (activity.isFinishing() || activity.isDestroyed()) {
                    Log.w(TAG, "SoftKeyboardBridge.show() runOnUiThread ignored: activity is finishing/destroyed");
                    return;
                }
                SessionControls.refreshTextInput();
                final BridgeEditText input = ensureEditor(activity);
                // A queued guest-focus request may arrive after Portal controls opened.
                // Keep the guest focus signal, but never cover native controls with its IME.
                if (!nativeWantsSoftKeyboard()) {
                    hide(activity);
                    return;
                }
                if (hasPhysicalKeyboard()) {
                    Log.i(TAG, "Physical keyboard present; suppressing soft input");
                    hide(activity);
                    return;
                }
                if (SessionControls.showPortalKeyboard()) {
                    hide(activity);
                    return;
                }
                // A show starts a new guest text context (another field, or the window came
                // back), so text mirrored from the previous one must not be editable anymore.
                input.flushPreedit();
                input.resetMirror();
                input.setVisibility(View.VISIBLE);
                input.setFocusableInTouchMode(true);
                boolean focusRequested = input.requestFocus();
                Log.i(TAG, "SoftKeyboardBridge editor requestFocus() result=" + focusRequested);
                input.pendingShow = true;
                // Posting to the UI queue waits for focus/window attachment deterministically;
                // unlike postDelayed it does not guess an emulator-specific timing budget.
                input.post(new Runnable() {
                    @Override
                    public void run() {
                        input.showSoftInputIfPending();
                    }
                });
            }
        });
    }

    /** Hide the IME and release the editor focus on the Android UI thread. */
    public static void hide(final Activity activity) {
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                SessionControls.refreshTextInput();
                BridgeEditText input = editor;
                if (input == null) {
                    return;
                }
                Log.i(TAG, "Hiding soft input from window");
                if (terminalInput) fitTerminal(activity, null);
                input.pendingShow = false;
                InputMethodManager manager =
                    (InputMethodManager) activity.getSystemService(Context.INPUT_METHOD_SERVICE);
                if (manager != null) {
                    manager.hideSoftInputFromWindow(input.getWindowToken(), 0);
                }
                // INVISIBLE first: clearFocus() on a still-focusable view can hand focus straight
                // back to it on older releases and summon the IME again.
                input.setVisibility(View.INVISIBLE);
                input.clearFocus();
                input.flushPreedit();
                input.resetMirror();
            }
        });
    }

    /**
     * The guest caret moved without the IME's involvement (tap or click into the text), so the
     * mirrored text no longer sits before it and must not be edited by autocorrect or deletes.
     * KWin (and IBus, on the toolkit's reset) commits any preedit on that tap itself.
     */
    public static void resetContext(final Activity activity) {
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                BridgeEditText input = editor;
                if (input != null && editorActivity == activity) {
                    input.resetMirror();
                }
            }
        });
    }

    /**
     * The user tapped the desktop while a guest text field had focus. Tapping a focused field
     * brings back a keyboard the user dismissed (Back, the keyboard's own hide key), as on
     * Android, but the guest reports nothing new for a field that kept focus. The text context
     * is unchanged, so unlike show() the mirror and preedit stay.
     */
    public static void reshow(final Activity activity) {
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                final BridgeEditText input = editor;
                if (input == null || editorActivity != activity || activity.isFinishing()) {
                    return;
                }
                // Let a tap that moved guest focus off the field report that first, so the
                // keyboard does not flash up over a button.
                input.postDelayed(new Runnable() {
                    @Override
                    public void run() {
                        if (editor != input || !nativeWantsSoftKeyboard() || hasPhysicalKeyboard()
                            || input.isImeShown()) {
                            return;
                        }
                        if (SessionControls.showPortalKeyboard()) {
                            return;
                        }
                        Log.i(TAG, "Tap on the desktop with a focused guest field; showing soft input");
                        input.setVisibility(View.VISIBLE);
                        input.setFocusableInTouchMode(true);
                        input.requestFocus();
                        input.pendingShow = true;
                        input.showSoftInputIfPending();
                    }
                }, RESHOW_DELAY_MS);
            }
        });
    }

    private static BridgeEditText ensureEditor(Activity activity) {
        if (editor != null && editorActivity == activity && editor.getParent() != null) {
            return editor;
        }

        // NativeActivity recreation gives us a new content FrameLayout. Detach the old editor
        // from its old parent before retaining a reference to the new activity, otherwise the
        // old Activity/View tree remains reachable for the rest of the process.
        if (editor != null && editor.getParent() instanceof FrameLayout) {
            ((FrameLayout) editor.getParent()).removeView(editor);
        }

        // Among the desktop's own views, which can be in another window than the activity's.
        if (!(activity instanceof PortalActivity)) {
            throw new IllegalStateException("the desktop has no activity");
        }
        FrameLayout root = ((PortalActivity) activity).overlayHost();

        BridgeEditText input = new BridgeEditText(activity);
        input.setBackgroundColor(Color.TRANSPARENT);
        input.setTextColor(Color.TRANSPARENT);
        input.setCursorVisible(false);
        input.setSingleLine(false);
        input.setFocusableInTouchMode(true);
        input.setShowSoftInputOnFocus(true);
        input.setVisibility(View.INVISIBLE);
        input.setAlpha(0.01f);
        input.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);

        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(1, 1);
        params.gravity = Gravity.BOTTOM | Gravity.START;
        params.leftMargin = 1;
        params.bottomMargin = 1;
        root.addView(input, params);
        editor = input;
        editorActivity = activity;
        return input;
    }

    /**
     * The editor mirrors the text typed into the guest since the last context reset, ending at
     * the guest caret. The IME edits it like any text field (so autocorrect, recorrection and
     * composing keyboards can replace earlier text through whichever InputConnection calls they
     * use), and every change is forwarded as the minimal backspace run plus insertion that turns
     * the previously sent text into the new one.
     *
     * The word the IME is still composing goes to the guest as preedit rather than text, so the
     * usual autocorrect (the composing "i" committed as "I ") replaces it in one input-method
     * frame. Deletes are only needed for real backspaces and recorrection of committed words:
     * Qt clients such as LibreOffice apply a Backspace key after text sent behind it, so a
     * delete-then-retype correction is not reliable there.
     */
    private static final class BridgeEditText extends EditText {
        private String sent = "";
        private String sentPreedit = "";
        private int batchDepth;
        private long editorGeneration = fieldGeneration;
        private boolean resetting;
        private boolean syncPosted;
        boolean pendingShow;

        BridgeEditText(Context context) {
            super(context);
            setInputType(INPUT_TYPE);
            setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI);
            // Catches edits made through InputConnection calls not wrapped below (newer API
            // additions such as replaceText); the wrapper syncs the common calls directly.
            addTextChangedListener(new TextWatcher() {
                @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
                @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
                @Override public void afterTextChanged(Editable s) { scheduleSync(); }
            });
        }

        @Override
        public WindowInsets onApplyWindowInsets(WindowInsets insets) {
            if (terminalInput && editor == this && getVisibility() == View.VISIBLE) {
                fitTerminal(editorActivity, insets);
            }
            return super.onApplyWindowInsets(insets);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        /** Set while a key typed on a keyboard is passed on to the Activity. */
        private boolean forwardingKey;

        /**
         * Keys typed on a keyboard (a physical one, scrcpy, adb) reach the guest as keys, as
         * they do while the editor is not engaged. Given to the IME, Gboard retyped them with
         * autocorrect, capitals and auto-spaces, and Ctrl/Alt shortcuts never reached the guest.
         * Keys an IME sends itself arrive after this stage and still go through the mirror.
         */
        @Override
        public boolean dispatchKeyEventPreIme(KeyEvent event) {
            int code = event.getKeyCode();
            // Back, volume, media and the like keep Android's own handling.
            Context context = getContext();
            if (forwardingKey || !(context instanceof Activity)
                || event.isSystem() || KeyEvent.isGamepadButton(code)
                || (event.getSource() & InputDevice.SOURCE_KEYBOARD) != InputDevice.SOURCE_KEYBOARD) {
                return super.dispatchKeyEventPreIme(event);
            }
            if (event.getAction() == KeyEvent.ACTION_DOWN) {
                // The guest text now changes without the mirror; restart the IME on empty.
                postReset();
            }
            boolean handled;
            forwardingKey = true;
            try {
                handled = ((Activity) context).dispatchKeyEvent(event);
            } finally {
                forwardingKey = false;
            }
            return handled || super.dispatchKeyEventPreIme(event);
        }

        @Override
        public boolean dispatchKeyEvent(KeyEvent event) {
            // Not consumed here, so the Activity's own key handling sends it to the guest.
            return !forwardingKey && super.dispatchKeyEvent(event);
        }

        void showSoftInputIfPending() {
            if (!pendingShow || getVisibility() != View.VISIBLE) {
                return;
            }
            if (!nativeWantsSoftKeyboard()) {
                pendingShow = false;
                return;
            }
            if (!isFocused() && !requestFocus()) {
                Log.i(TAG, "Bridge editor cannot take focus yet; retrying on window focus");
                return;
            }
            InputMethodManager manager =
                (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (manager == null) {
                return;
            }
            Log.i(TAG, "Requesting showSoftInput for bridge editor");
            if (manager.showSoftInput(this, InputMethodManager.SHOW_IMPLICIT)
                || manager.showSoftInput(this, 0)) {
                pendingShow = false;
                Log.i(TAG, "manager.showSoftInput accepted");
            } else {
                // Refused while the window lacks input focus (resume, notification shade or a
                // dialog closing); onWindowFocusChanged retries once it can host the IME.
                Log.i(TAG, "manager.showSoftInput refused; retrying on window focus");
            }
        }

        @Override
        public void onWindowFocusChanged(boolean hasWindowFocus) {
            super.onWindowFocusChanged(hasWindowFocus);
            if (hasWindowFocus) {
                // GameActivity hands view focus to its SurfaceView on every window focus gain,
                // which has no InputConnection; an engaged editor takes it back.
                if (getVisibility() == View.VISIBLE && !isFocused()) {
                    requestFocus();
                }
                showSoftInputIfPending();
            }
        }

        /** Whether the IME is on screen; false where Android cannot tell (before API 30). */
        boolean isImeShown() {
            if (Build.VERSION.SDK_INT < 30 || getVisibility() != View.VISIBLE || !isFocused()) {
                return false;
            }
            WindowInsets insets = getRootWindowInsets();
            return insets != null && insets.isVisible(WindowInsets.Type.ime());
        }

        /** Commit the preedit shown in the guest, for resets the guest does not see itself. */
        void flushPreedit() {
            if (editorGeneration == fieldGeneration && !sentPreedit.isEmpty()) {
                nativeOnPreeditFlush();
                sentPreedit = "";
            }
        }

        /** Forget the mirrored text without touching the guest and restart the IME on empty. */
        void resetMirror() { resetMirror(false); }

        void resetMirror(boolean fieldChanged) {
            if (fieldChanged) {
                editorGeneration = fieldGeneration;
                batchDepth = 0;
            }
            Editable content = getText();
            sentPreedit = "";
            if (content == null || (!fieldChanged && content.length() == 0 && sent.isEmpty())) {
                sent = "";
                return;
            }
            resetting = true;
            try {
                BaseInputConnection.removeComposingSpans(content);
                content.clear();
            } finally {
                resetting = false;
            }
            sent = "";
            InputMethodManager manager =
                (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (manager != null) {
                manager.restartInput(this);
            }
        }

        private void postReset() {
            post(new Runnable() {
                @Override
                public void run() {
                    // A reset mid-composition would orphan the word the IME is still building.
                    Editable content = getText();
                    if (content != null && BaseInputConnection.getComposingSpanStart(content) >= 0) {
                        return;
                    }
                    resetMirror();
                }
            });
        }

        private void scheduleSync() {
            if (resetting || syncPosted) {
                return;
            }
            syncPosted = true;
            post(new Runnable() {
                @Override
                public void run() {
                    syncPosted = false;
                    if (batchDepth == 0) {
                        sync();
                    }
                }
            });
        }

        void sync() {
            sync(false);
        }

        /**
         * Send the guest whatever turns the previously sent text into the editor's text, with
         * the composing word as preedit unless {@code commitComposing} (Enter) or the focused
         * guest client has no input-method channel to show one.
         */
        void sync(boolean commitComposing) {
            if (resetting || editorGeneration != fieldGeneration) {
                return;
            }
            Editable content = getText();
            String now = content == null ? "" : content.toString();
            String committed = now;
            String preedit = "";
            if (!commitComposing && content != null && nativeIsPreeditSupported()) {
                int start = BaseInputConnection.getComposingSpanStart(content);
                int end = BaseInputConnection.getComposingSpanEnd(content);
                // Only a word composed at the end and not yet sent is held back: recomposing a
                // word the guest already has keeps it as text, it is never taken away again.
                if (start >= 0 && start < end && end == now.length()
                    && end - start <= 1000 && start >= commonPrefix(now, sent)) {
                    committed = now.substring(0, start);
                    preedit = now.substring(start);
                }
            }

            if (!committed.equals(sent)) {
                int prefix = commonPrefix(committed, sent);
                int removed = sent.codePointCount(prefix, sent.length());
                String added = committed.substring(prefix).replace("\r\n", "\n").replace('\r', '\n');
                sent = committed;

                sendBackspaces(removed);
                int from = 0;
                int newline;
                while ((newline = added.indexOf('\n', from)) >= 0) {
                    sendText(added.substring(from, newline));
                    nativeOnTextCommit("\n");
                    from = newline + 1;
                }
                sendText(added.substring(from));
                // A commit replaces the guest preedit in the same input-method frame.
                if (!added.isEmpty()) {
                    sentPreedit = "";
                }
                // After Enter the guest caret may be in another context (submitted field, new
                // prompt); text before it must not be editable through the old mirror.
                if (added.indexOf('\n') >= 0 || committed.length() > MAX_MIRROR_CHARS) {
                    postReset();
                }
            }
            if (!preedit.equals(sentPreedit)) {
                nativeOnPreedit(preedit);
                sentPreedit = preedit;
            }
        }

        private static int commonPrefix(String a, String b) {
            int limit = Math.min(a.length(), b.length());
            int prefix = 0;
            while (prefix < limit && a.charAt(prefix) == b.charAt(prefix)) {
                prefix++;
            }
            // Never split a surrogate pair.
            if (prefix > 0 && Character.isHighSurrogate(a.charAt(prefix - 1))) {
                prefix--;
            }
            return prefix;
        }

        /** Delete one code point (or the selection) before the editor caret, as Backspace. */
        void deleteBackward() {
            Editable content = getText();
            int start = Selection.getSelectionStart(content);
            int end = Selection.getSelectionEnd(content);
            if (content == null || start < 0 || end < 0) {
                sync();
                sendBackspaces(1);
                return;
            }
            if (start != end) {
                content.delete(Math.min(start, end), Math.max(start, end));
            } else if (start > 0) {
                int length = Character.charCount(Character.codePointBefore(content, start));
                content.delete(start - length, start);
            } else {
                // Nothing mirrored before the caret, but the guest may still have text there.
                sync();
                sendBackspaces(1);
                return;
            }
            sync();
        }

        private void sendBackspaces(int count) {
            if (count > 0 && !sentPreedit.isEmpty()) {
                // A Backspace must reach committed text, not the preedit shown before it.
                nativeOnPreedit("");
                sentPreedit = "";
            }
            // The IBus engine caps one DELETE command at 64, so long runs go out in pieces.
            while (count > 0) {
                int run = Math.min(count, 64);
                char[] chars = new char[run];
                Arrays.fill(chars, '\b');
                nativeOnTextCommit(new String(chars));
                count -= run;
            }
        }

        private static void sendText(String text) {
            int from = 0;
            while (from < text.length()) {
                int to = Math.min(text.length(), from + MAX_COMMIT_CHARS);
                if (to < text.length() && Character.isHighSurrogate(text.charAt(to - 1))) {
                    to--;
                }
                nativeOnTextCommit(text.substring(from, to));
                from = to;
            }
        }

        private int charsBeforeCaret() {
            return Math.max(Selection.getSelectionStart(getText()), 0);
        }

        private int codePointsBeforeCaret() {
            Editable content = getText();
            int start = charsBeforeCaret();
            return content == null || start == 0 ? 0 : Character.codePointCount(content, 0, start);
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            // TextView's own connection keeps batch edits, selection updates and extracted
            // text consistent for the IME; the wrapper only forwards the resulting edits.
            InputConnection target = super.onCreateInputConnection(outAttrs);
            final long generation = fieldGeneration;
            if (terminalInput) {
                outAttrs.inputType = INPUT_TYPE | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            } else {
                outAttrs.inputType = privateInput
                    ? InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                    : INPUT_TYPE;
            }
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | (privateInput ? EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING : 0);
            if (target == null) {
                return null;
            }
            batchDepth = 0;
            return new InputConnectionWrapper(target, true) {
                private boolean edited(boolean result) {
                    if (batchDepth == 0) {
                        sync();
                    }
                    return result;
                }

                @Override
                public boolean beginBatchEdit() {
                    if (generation != fieldGeneration) return false;
                    batchDepth++;
                    return super.beginBatchEdit();
                }

                @Override
                public boolean endBatchEdit() {
                    if (generation != fieldGeneration) return false;
                    boolean result = super.endBatchEdit();
                    if (batchDepth > 0) {
                        batchDepth--;
                    }
                    return edited(result);
                }

                @Override
                public boolean commitText(CharSequence text, int newCursorPosition) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.commitText(text, newCursorPosition));
                }

                @Override
                public boolean setComposingText(CharSequence text, int newCursorPosition) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.setComposingText(text, newCursorPosition));
                }

                @Override
                public boolean setComposingRegion(int start, int end) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.setComposingRegion(start, end));
                }

                @Override
                public boolean finishComposingText() {
                    if (generation != fieldGeneration) return false;
                    return edited(super.finishComposingText());
                }

                @Override
                public boolean commitCompletion(CompletionInfo text) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.commitCompletion(text));
                }

                @Override
                public boolean commitCorrection(CorrectionInfo correctionInfo) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.commitCorrection(correctionInfo));
                }

                @Override
                public boolean performContextMenuAction(int id) {
                    if (generation != fieldGeneration) return false;
                    return edited(super.performContextMenuAction(id));
                }

                @Override
                public boolean deleteSurroundingText(int beforeLength, int afterLength) {
                    if (generation != fieldGeneration) return false;
                    // Deletes reaching past the mirrored text still remove guest text (e.g.
                    // Backspace in an empty editor), so the excess goes out as Backspace.
                    int excess = Math.max(0, beforeLength - charsBeforeCaret());
                    boolean result = edited(super.deleteSurroundingText(beforeLength, afterLength));
                    sendBackspaces(excess);
                    return result;
                }

                @Override
                public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
                    if (generation != fieldGeneration) return false;
                    int excess = Math.max(0, beforeLength - codePointsBeforeCaret());
                    boolean result =
                        edited(super.deleteSurroundingTextInCodePoints(beforeLength, afterLength));
                    sendBackspaces(excess);
                    return result;
                }

                @Override
                public boolean sendKeyEvent(KeyEvent event) {
                    if (generation != fieldGeneration) return false;
                    // Some IMEs send Enter/Backspace through sendKeyEvent instead of text edits.
                    if (event != null && event.getAction() == KeyEvent.ACTION_DOWN) {
                        switch (event.getKeyCode()) {
                            case KeyEvent.KEYCODE_ENTER:
                                sync(true);
                                nativeOnTextCommit("\n");
                                postReset();
                                return true;
                            case KeyEvent.KEYCODE_DEL:
                                deleteBackward();
                                return true;
                            default:
                                break;
                        }
                    }
                    return super.sendKeyEvent(event);
                }

                @Override
                public boolean performEditorAction(int actionCode) {
                    if (generation != fieldGeneration) return false;
                    sync(true);
                    nativeOnTextCommit("\n");
                    postReset();
                    return true;
                }

                @Override
                public void closeConnection() {
                    if (generation != fieldGeneration) return;
                    super.closeConnection();
                    batchDepth = 0;
                    sync();
                }
            };
        }
    }

    private static native void nativeOnTextCommit(String text);
    private static native void nativeOnPreedit(String text);
    private static native void nativeOnPreeditFlush();
    private static native boolean nativeIsPreeditSupported();
    private static native boolean nativeWantsSoftKeyboard();
    private static native void nativeOnInputDevicesChanged(boolean hasPhysicalKeyboard, boolean hasDesktopInput);
}
