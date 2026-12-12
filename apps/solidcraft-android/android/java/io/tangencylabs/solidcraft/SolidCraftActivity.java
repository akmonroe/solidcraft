package io.tangencylabs.solidcraft;

import android.Manifest;
import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.Rect;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.system.Os;
import android.text.InputType;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsAnimation;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.ByteArrayOutputStream;
import java.util.List;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

/**
 * SolidCraft's one Activity: Android's {@link NativeActivity}, which runs the Rust app
 * ({@code libsolidcraft_android.so}, {@code android_main}), plus what Android only offers in Java.
 *
 * <p>Everything this class hears for the app (a picked document, a document opened from another
 * app, typed text, the screen insets) goes into one queue of JSON events, which the Rust side takes
 * once a frame ({@link #takeEvents}); {@link #nativeWake} asks it for a frame when one arrives.
 * The Rust side calls the static methods below; any that touch the user interface run on the main
 * thread.
 */
public final class SolidCraftActivity extends NativeActivity {
    private static final String TAG = "SolidCraft";

    static {
        // NativeActivity loads the library itself, through a loader Java's native-method lookup
        // doesn't search: loaded here first (the same file, so the same library), it finds
        // nativeWake. Nothing in the library runs before onCreate.
        System.loadLibrary("solidcraft_android");
    }

    /** Rust's (src/java.rs): asks the app for a frame, so a queued event is read at once. */
    private static native void nativeWake();

    /** Cancel the in-flight assistant turn immediately (sets a flag + wakes logic). */
    private static native void nativeAssistantStop();

    /** Allow (`allow=true`) or deny a held approval by id. */
    private static native void nativeAssistantApproval(long id, boolean allow);

    /**
     * Periodic poke from {@link AssistantService} while a turn runs in the background: runs a
     * logic pass even when the window is gone after Suspended.
     */
    public static void pulseAssistantLogic() {
        wake();
    }

    private static final Object LOCK = new Object();
    /** The events not yet taken; guarded by {@link #LOCK}. */
    private static JSONArray events = new JSONArray();
    /** At most this many events wait; a flood beyond it is dropped. */
    private static final int MAX_EVENTS = 4096;

    private static final int REQ_POST_NOTIFICATIONS = 5806;

    /** The running Activity, for the Rust side's calls; null once it is destroyed. */
    private static volatile SolidCraftActivity current;
    /** The application, for document copies that outlive an Activity. */
    private static volatile Context application;
    /** True after we have asked for POST_NOTIFICATIONS once this process. */
    private static volatile boolean askedNotifications;

    private TextInput input;
    private boolean keyboardWanted;
    /** Last keyboard height posted (px). */
    private int lastKeyboardPx = -1;
    /**
     * True once this show cycle has received a non-zero IME height (from WindowInsets or the
     * visible-frame fallback). Used so a late zero inset does not clear a fallback height before
     * the IME appears, while a real user dismiss after the keyboard was up still posts 0.
     */
    private boolean sawKeyboardThisShow;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    /** While the soft keyboard is wanted, keep reading root insets until the IME height arrives. */
    private final Runnable insetPoll = new Runnable() {
        @Override
        public void run() {
            if (!keyboardWanted || current != SolidCraftActivity.this) {
                return;
            }
            publishRootInsets();
            if (lastKeyboardPx <= 0) {
                mainHandler.postDelayed(this, 50);
            }
        }
    };
    private final ViewTreeObserver.OnGlobalLayoutListener layoutInsetCheck =
            this::publishVisibleFrameFallback;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        application = getApplicationContext();
        prepareEnvironment();
        // Loads the library and starts android_main on a thread of its own.
        super.onCreate(savedInstanceState);
        current = this;
        drawEdgeToEdge();
        input = new TextInput(this);
        addContentView(input, new ViewGroup.LayoutParams(1, 1));
        // NativeActivity's surface can swallow inset dispatch on some OEMs (Galaxy). Listen on
        // the decor, the content root and the text view, and also on IME animation progress, so
        // the keyboard height reaches egui and the assistant prompt sits above it.
        View decor = getWindow().getDecorView();
        listenForInsets(decor);
        View content = findViewById(android.R.id.content);
        if (content != null) {
            listenForInsets(content);
        }
        listenForInsets(input);
        decor.getViewTreeObserver().addOnGlobalLayoutListener(layoutInsetCheck);
        decor.requestApplyInsets();
        publishRootInsets();
        // Brought back after Android ended the process, or from Recents, the Activity is handed
        // the intent it was first started with again: a document it opened then is open already
        // (the app reopens what was open), and must not open twice.
        Intent intent = getIntent();
        boolean again = savedInstanceState != null
                || (intent != null && (intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0);
        if (!again) {
            opened(intent);
        }
    }

    /**
     * WindowInsets for system bars, cutout and the IME, including animation frames while the
     * keyboard is sliding. Returning the insets unchanged keeps NativeActivity's surface layout.
     */
    private void listenForInsets(View view) {
        view.setOnApplyWindowInsetsListener((v, insets) -> {
            postInsets(insets);
            return v.onApplyWindowInsets(insets);
        });
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            view.setWindowInsetsAnimationCallback(new WindowInsetsAnimation.Callback(
                    WindowInsetsAnimation.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                @Override
                public WindowInsets onProgress(WindowInsets insets,
                        List<WindowInsetsAnimation> runningAnimations) {
                    postInsets(insets);
                    return insets;
                }

                @Override
                public void onEnd(WindowInsetsAnimation animation) {
                    publishRootInsets();
                }
            });
        }
    }

    /** Read the decor's current root insets and post them (or a visible-frame fallback). */
    private void publishRootInsets() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            WindowInsets root = decor.getRootWindowInsets();
            if (root != null) {
                postInsets(root);
                return;
            }
        }
        publishVisibleFrameFallback();
    }

    /**
     * When WindowInsets have not yet reported an IME height (seen on some Galaxy builds with
     * {@code ADJUST_NOTHING}), fall back to the visible display frame so the layout still lifts.
     */
    private void publishVisibleFrameFallback() {
        if (!keyboardWanted || lastKeyboardPx > 0) {
            return;
        }
        int keyboard = visibleFrameKeyboardPx();
        if (keyboard <= 0) {
            return;
        }
        View decor = getWindow().getDecorView();
        Rect visible = new Rect();
        decor.getWindowVisibleDisplayFrame(visible);
        int left = Math.max(0, visible.left);
        int top = Math.max(0, visible.top);
        int right = Math.max(0, decor.getWidth() - visible.right);
        postInsetValues(left, top, right, 0, keyboard);
    }

    /**
     * Points the environment at the app's own storage before the library starts: every folder
     * the engine resolves (settings, recovery, crash reports, the log, temporary files) is found
     * through it. {@code RUST_MIN_STACK} gives the threads Rust starts, {@code android_main}
     * among them, the 8 MiB stack a desktop's main thread has, where the geometry kernel's
     * deepest recursion runs (Rust's own default is 2 MiB).
     */
    private void prepareEnvironment() {
        File files = getFilesDir();
        File cache = getCacheDir();
        try {
            Os.setenv("HOME", files.getAbsolutePath(), true);
            Os.setenv("TMPDIR", cache.getAbsolutePath(), true);
            Os.setenv("XDG_CONFIG_HOME", new File(files, ".config").getAbsolutePath(), true);
            Os.setenv("XDG_DATA_HOME", new File(files, ".local/share").getAbsolutePath(), true);
            Os.setenv("XDG_CACHE_HOME", cache.getAbsolutePath(), true);
            Os.setenv("RUST_MIN_STACK", "8388608", false);
            Os.setenv("RUST_BACKTRACE", "1", false);
            // A test build's control channel (src/control.rs) listens only when started with a
            // token; a build without it has no listener, whatever the Activity is started with.
            Intent intent = getIntent();
            String token = intent == null ? null : intent.getStringExtra("control_token");
            if (token != null) {
                Os.setenv("SOLIDCRAFT_CONTROL_TOKEN", token, true);
                Os.setenv("SOLIDCRAFT_CONTROL_PORT", Integer.toString(intent.getIntExtra("control_port", 7878)), true);
            }
        } catch (Exception e) {
            Log.e(TAG, "the environment could not be set", e);
        }
    }

    /**
     * The app draws behind the system bars and lays itself out inside the insets it is told
     * ({@link #postInsets}); the status bar is hidden until swiped in, the navigation bar stays.
     * Before Android 11 the same is asked with the older flags.
     */
    @SuppressWarnings("deprecation")
    private void drawEdgeToEdge() {
        Window window = getWindow();
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING
                | WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.getAttributes().layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false);
            WindowInsetsController controller = window.getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.statusBars());
                controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        } else {
            window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        }
        window.setNavigationBarColor(Color.TRANSPARENT);
        window.setStatusBarColor(Color.TRANSPARENT);
    }

    @SuppressWarnings("deprecation")
    private void postInsets(WindowInsets insets) {
        int left, top, right, bottom, keyboard;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            android.graphics.Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            android.graphics.Insets ime = insets.getInsets(WindowInsets.Type.ime());
            left = bars.left;
            top = bars.top;
            right = bars.right;
            bottom = bars.bottom;
            boolean imeVisible = insets.isVisible(WindowInsets.Type.ime());
            if (imeVisible || ime.bottom > 0) {
                keyboard = Math.max(0, ime.bottom);
            } else if (keyboardWanted) {
                // NativeActivity on some Galaxy builds misses Type.ime() while Gboard is up.
                // Prefer a visible-frame height; if we already posted one and the frame still
                // looks open, hold it so a spurious zero inset does not drop the prompt under
                // the keyboard. A frame that has grown back means the user dismissed the IME.
                int frame = visibleFrameKeyboardPx();
                if (frame > 0) {
                    keyboard = frame;
                } else if (lastKeyboardPx > 0 && sawKeyboardThisShow) {
                    keyboard = 0;
                } else {
                    keyboard = Math.max(0, lastKeyboardPx);
                }
            } else {
                keyboard = 0;
            }
        } else {
            left = insets.getSystemWindowInsetLeft();
            top = insets.getSystemWindowInsetTop();
            right = insets.getSystemWindowInsetRight();
            bottom = insets.getStableInsetBottom();
            int all = insets.getSystemWindowInsetBottom();
            keyboard = all > bottom ? all : 0;
        }
        postInsetValues(left, top, right, bottom, keyboard);
    }

    /** Soft-keyboard height from the visible display frame, or 0 when it does not shrink. */
    private int visibleFrameKeyboardPx() {
        View decor = getWindow().getDecorView();
        int height = decor.getHeight();
        if (height <= 0) {
            return 0;
        }
        Rect visible = new Rect();
        decor.getWindowVisibleDisplayFrame(visible);
        return Math.max(0, height - visible.bottom);
    }

    private void postInsetValues(int left, int top, int right, int bottom, int keyboard) {
        if (keyboard < 0) {
            keyboard = 0;
        }
        lastKeyboardPx = keyboard;
        if (keyboard > 0) {
            sawKeyboardThisShow = true;
            mainHandler.removeCallbacks(insetPoll);
        }
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "insets");
            event.put("left", left);
            event.put("top", top);
            event.put("right", right);
            event.put("bottom", bottom);
            event.put("keyboard", keyboard);
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "insets", e);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        opened(intent);
    }

    /** A document another app handed over ("Open with", a share): the app copies it in and opens it. */
    @SuppressWarnings("deprecation")
    private void opened(Intent intent) {
        if (intent == null) {
            return;
        }
        String action = intent.getAction();
        Uri uri = null;
        if (Intent.ACTION_VIEW.equals(action) || Intent.ACTION_EDIT.equals(action)) {
            uri = intent.getData();
        } else if (Intent.ACTION_SEND.equals(action)) {
            Object stream = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            uri = stream instanceof Uri ? (Uri) stream : null;
        }
        if (uri == null) {
            return;
        }
        boolean writable = (intent.getFlags() & Intent.FLAG_GRANT_WRITE_URI_PERMISSION) != 0;
        keepAccess(uri, intent.getFlags());
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "opened");
            event.put("uri", uri.toString());
            event.put("name", displayName(uri));
            event.put("writable", writable);
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "opened", e);
        }
        // Handled once: a configuration change must not open it again.
        intent.setAction(null);
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        Uri uri = resultCode == RESULT_OK && data != null ? data.getData() : null;
        if (uri != null) {
            keepAccess(uri, data.getFlags());
            // A folder pick is remembered only when Preferences stores it as the designs folder,
            // so browsing a folder for something else does not change where Save writes.
            rememberPlace(uri, false);
        }
        if (requestCode == TREE_REQUEST) {
            try {
                JSONObject event = new JSONObject();
                event.put("kind", "folder");
                event.put("uri", uri == null ? JSONObject.NULL : uri.toString());
                post(event);
            } catch (JSONException e) {
                Log.e(TAG, "folder", e);
            }
            return;
        }
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "picked");
            event.put("request", requestCode);
            event.put("uri", uri == null ? JSONObject.NULL : uri.toString());
            event.put("name", uri == null ? JSONObject.NULL : displayName(uri));
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "picked", e);
        }
    }

    /** Keep the access a picker granted after the app restarts, where the provider allows it. */
    private void keepAccess(Uri uri, int flags) {
        int access = flags & (Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        if ((flags & Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION) == 0 || access == 0) {
            return;
        }
        try {
            getContentResolver().takePersistableUriPermission(uri, access);
        } catch (Exception e) {
            Log.w(TAG, "the access to " + uri + " lasts until the app restarts: " + e);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && keyboardWanted) {
            showKeyboardNow(true);
        }
    }

    @Override
    protected void onDestroy() {
        mainHandler.removeCallbacks(insetPoll);
        View decor = getWindow() != null ? getWindow().getDecorView() : null;
        if (decor != null) {
            decor.getViewTreeObserver().removeOnGlobalLayoutListener(layoutInsetCheck);
        }
        current = null;
        super.onDestroy();
        // The library's event loop cannot start again in this process: a new Activity starts in a
        // new one. android_main has returned by now (its state is saved), and normally the
        // process has already ended with it. Keep the process only while the assistant foreground
        // service is still finishing a turn (window gone / Suspended path); otherwise end it.
        if (!AssistantService.isActive()) {
            Process.killProcess(Process.myPid());
        }
    }

    // ---- The event queue ------------------------------------------------------------------------

    private static void post(JSONObject event) {
        synchronized (LOCK) {
            if (events.length() >= MAX_EVENTS) {
                return;
            }
            events.put(event);
        }
        wake();
    }

    private static void wake() {
        try {
            nativeWake();
        } catch (UnsatisfiedLinkError e) {
            // The library is not loaded yet: it reads the queue once it starts.
        }
    }

    /** The events since the last call, as a JSON array. Called by the Rust side once a frame. */
    public static String takeEvents() {
        synchronized (LOCK) {
            if (events.length() == 0) {
                return "[]";
            }
            String all = events.toString();
            events = new JSONArray();
            return all;
        }
    }

    // ---- The on-screen keyboard -------------------------------------------------------------------

    /** Show or hide the on-screen keyboard for the field that has the focus in the app. */
    public static void showKeyboard(boolean show) {
        SolidCraftActivity activity = current;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(() -> {
            activity.keyboardWanted = show;
            activity.showKeyboardNow(show);
        });
    }

    private void showKeyboardNow(boolean show) {
        InputMethodManager imm = (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm == null || input == null) {
            return;
        }
        View decor = getWindow().getDecorView();
        if (show) {
            sawKeyboardThisShow = false;
            lastKeyboardPx = -1;
            input.composing = false;
            input.requestFocus();
            imm.restartInput(input);
            imm.showSoftInput(input, InputMethodManager.SHOW_IMPLICIT);
            // Ask for a fresh inset pass after the IME starts; poll until a height arrives so a
            // Galaxy NativeActivity that delays Type.ime() still lifts the assistant prompt.
            decor.requestApplyInsets();
            input.post(() -> {
                publishRootInsets();
                decor.requestApplyInsets();
            });
            mainHandler.removeCallbacks(insetPoll);
            mainHandler.postDelayed(insetPoll, 32);
        } else {
            mainHandler.removeCallbacks(insetPoll);
            imm.hideSoftInputFromWindow(input.getWindowToken(), 0);
            input.clearFocus();
            sawKeyboardThisShow = false;
            lastKeyboardPx = -1;
            decor.requestApplyInsets();
            input.post(this::publishRootInsets);
        }
    }

    private static void typed(String kind, String field, String value) {
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "typed");
            JSONObject typed = new JSONObject();
            typed.put("kind", kind);
            typed.put(field, value);
            event.put("typed", typed);
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "typed", e);
        }
    }

    /**
     * The view the on-screen keyboard types into. It holds no text itself: everything typed goes
     * to the app's field, which shows it, so the keyboard is told the field is empty, and it sends
     * its deletions as keys. A field of numbers and expressions wants no predictions, no
     * corrections and no full-screen editor.
     */
    private static final class TextInput extends View {
        boolean composing;

        TextInput(Context context) {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo info) {
            info.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            info.imeOptions = EditorInfo.IME_ACTION_DONE
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN;
            info.initialSelStart = 0;
            info.initialSelEnd = 0;
            return new Connection(this);
        }
    }

    private static final class Connection extends BaseInputConnection {
        private final TextInput view;

        Connection(TextInput view) {
            super(view, false);
            this.view = view;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            view.composing = false;
            typed("commit", "text", text.toString());
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            view.composing = text.length() > 0;
            typed("compose", "text", text.toString());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            // The composed text stays as it is shown: it becomes the committed text.
            view.composing = false;
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            for (int i = 0; i < Math.min(beforeLength, 256); i++) {
                typed("key", "key", "backspace");
            }
            for (int i = 0; i < Math.min(afterLength, 256); i++) {
                typed("key", "key", "delete");
            }
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            String key;
            switch (event.getKeyCode()) {
                case KeyEvent.KEYCODE_DEL: key = "backspace"; break;
                case KeyEvent.KEYCODE_FORWARD_DEL: key = "delete"; break;
                case KeyEvent.KEYCODE_ENTER:
                case KeyEvent.KEYCODE_NUMPAD_ENTER: key = "enter"; break;
                case KeyEvent.KEYCODE_DPAD_LEFT: key = "left"; break;
                case KeyEvent.KEYCODE_DPAD_RIGHT: key = "right"; break;
                case KeyEvent.KEYCODE_MOVE_HOME: key = "home"; break;
                case KeyEvent.KEYCODE_MOVE_END: key = "end"; break;
                case KeyEvent.KEYCODE_TAB: key = "tab"; break;
                default:
                    int c = event.getUnicodeChar();
                    if (c != 0) {
                        typed("commit", "text", new String(Character.toChars(c)));
                    }
                    return true;
            }
            typed("key", "key", key);
            return true;
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            typed("key", "key", "enter");
            return true;
        }
    }

    // ---- Documents (the Storage Access Framework) -------------------------------------------------

    /** Ask for a document to open; the answer is a "picked" event with this request number. */
    public static void pickOpen(int request, String[] mimeTypes) {
        SolidCraftActivity activity = current;
        if (activity == null) {
            answerCancelled(request);
            return;
        }
        activity.runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("*/*");
            if (mimeTypes != null && mimeTypes.length > 0) {
                intent.putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes);
            }
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            aimAtLastPlace(intent);
            start(activity, intent, request);
        });
    }

    /** Ask where to save a new document named {@code name}; answered as {@link #pickOpen} is. */
    public static void pickSave(int request, String name, String mimeType) {
        SolidCraftActivity activity = current;
        if (activity == null) {
            answerCancelled(request);
            return;
        }
        activity.runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType(mimeType);
            intent.putExtra(Intent.EXTRA_TITLE, name);
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            aimAtLastPlace(intent);
            start(activity, intent, request);
        });
    }

    /** Request code for the folder picker; document pickers use their own request numbers. */
    private static final int TREE_REQUEST = 0x51f0;

    /** Ask for a folder to remember as the place Save writes new files. */
    public static void pickTree(int request) {
        // The result is recognised by TREE_REQUEST; the caller's number is unused.
        if (request < 0) {
            return;
        }
        SolidCraftActivity activity = current;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
            aimAtLastPlace(intent);
            start(activity, intent, TREE_REQUEST);
        });
    }

    /** Remember {@code uri} as the folder later saves of new files go to. */
    public static void rememberDefaultFolder(String uri) {
        SharedPreferences prefs = prefs();
        if (prefs == null || uri == null || uri.isEmpty()) {
            return;
        }
        prefs.edit().putString("default_folder", uri).apply();
    }

    /** Forget the remembered folder, so the next save asks where to put the file. */
    public static void clearDefaultFolder() {
        SharedPreferences prefs = prefs();
        if (prefs == null) {
            return;
        }
        prefs.edit().remove("default_folder").apply();
    }

    /** The remembered folder's tree URI, or empty when none is set. */
    public static String defaultFolder() {
        SharedPreferences prefs = prefs();
        if (prefs == null) {
            return "";
        }
        String tree = prefs.getString("default_folder", "");
        return tree == null ? "" : tree;
    }

    /**
     * Create {@code name} in the remembered folder. Returns the new document URI, or null when
     * no folder is remembered or the provider refuses (the caller then shows the save picker).
     */
    public static String createInFolder(String name, String mimeType) {
        String tree = defaultFolder();
        Context context = application;
        if (tree.isEmpty() || context == null || name == null || name.isEmpty()) {
            return null;
        }
        try {
            Uri treeUri = Uri.parse(tree);
            Uri parent = DocumentsContract.buildDocumentUriUsingTree(treeUri, DocumentsContract.getTreeDocumentId(treeUri));
            Uri created = DocumentsContract.createDocument(context.getContentResolver(), parent, mimeType, name);
            if (created == null) {
                return null;
            }
            rememberPlace(created, false);
            try {
                context.getContentResolver().takePersistableUriPermission(
                        created, Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            } catch (Exception e) {
                // The tree grant already covers documents created inside it.
                Log.w(TAG, "the access to " + created + " lasts with the remembered folder: " + e);
            }
            return created.toString();
        } catch (Exception e) {
            Log.w(TAG, "could not create " + name + " in the remembered folder: " + e);
            return null;
        }
    }

    private static SharedPreferences prefs() {
        Context context = application;
        if (context == null) {
            return null;
        }
        return context.getSharedPreferences("solidcraft-documents", Context.MODE_PRIVATE);
    }

    private static void rememberPlace(Uri uri, boolean folder) {
        SharedPreferences prefs = prefs();
        if (prefs == null || uri == null) {
            return;
        }
        SharedPreferences.Editor edit = prefs.edit().putString("last_document", uri.toString());
        if (folder) {
            edit.putString("default_folder", uri.toString());
        }
        edit.apply();
    }

    private static void aimAtLastPlace(Intent intent) {
        SharedPreferences prefs = prefs();
        if (prefs == null || Build.VERSION.SDK_INT < 26) {
            return;
        }
        String last = prefs.getString("default_folder", "");
        if (last == null || last.isEmpty()) {
            last = prefs.getString("last_document", "");
        }
        if (last == null || last.isEmpty()) {
            return;
        }
        try {
            intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, Uri.parse(last));
        } catch (Exception e) {
            Log.w(TAG, "last folder not used: " + e);
        }
    }

    private static void start(SolidCraftActivity activity, Intent intent, int request) {
        try {
            activity.startActivityForResult(intent, request);
        } catch (Exception e) {
            Log.e(TAG, "no document picker", e);
            answerCancelled(request);
        }
    }

    private static void answerCancelled(int request) {
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "picked");
            event.put("request", request);
            event.put("uri", JSONObject.NULL);
            event.put("name", JSONObject.NULL);
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "picked", e);
        }
    }

    /** The name a document's provider shows for it, or its uri's last part. */
    private static String displayName(Uri uri) {
        Context context = application;
        if (context != null) {
            try (Cursor cursor = context.getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                if (cursor != null && cursor.moveToFirst() && !cursor.isNull(0)) {
                    return cursor.getString(0);
                }
            } catch (Exception e) {
                Log.w(TAG, "no name for " + uri + ": " + e);
            }
        }
        String last = uri.getLastPathSegment();
        return last == null ? "" : last;
    }

    /**
     * Copy document {@code uri} into the file at {@code path}. Blocks: called on a worker thread.
     * Returns null, or what went wrong.
     */
    public static String copyIn(String uri, String path) {
        Context context = application;
        if (context == null) {
            return "the app is closing";
        }
        File file = new File(path);
        File parent = file.getParentFile();
        if (parent != null && !parent.isDirectory() && !parent.mkdirs()) {
            return "cannot make " + parent;
        }
        File part = new File(path + ".part");
        try (InputStream in = context.getContentResolver().openInputStream(Uri.parse(uri));
                OutputStream out = new FileOutputStream(part)) {
            if (in == null) {
                return "the document cannot be read";
            }
            copy(in, out);
        } catch (Exception e) {
            part.delete();
            return e.toString();
        }
        if (!part.renameTo(file)) {
            part.delete();
            return "cannot write " + path;
        }
        return null;
    }

    /**
     * Copy the file at {@code path} over document {@code uri}. Blocks: called on a worker thread.
     * The previous bytes are kept until the new ones are written in full, and put back if the
     * write fails, so a failed save does not leave a truncated document.
     * Returns null, or what went wrong.
     */
    public static String copyOut(String path, String uri) {
        Context context = application;
        if (context == null) {
            return "the app is closing";
        }
        ContentResolver resolver = context.getContentResolver();
        Uri target = Uri.parse(uri);
        byte[] previous = null;
        boolean hadPrevious = false;
        try (InputStream existing = resolver.openInputStream(target)) {
            if (existing != null) {
                previous = readAll(existing);
                hadPrevious = true;
            }
        } catch (Exception e) {
            // A document just created may not be readable yet; a failed write then has nothing to restore.
            Log.w(TAG, "no previous contents for " + uri + ": " + e);
        }
        byte[] next;
        try (InputStream in = new FileInputStream(path)) {
            next = readAll(in);
        } catch (Exception e) {
            return e.toString();
        }
        try (OutputStream out = openTruncated(resolver, target)) {
            if (out == null) {
                return "the document cannot be written";
            }
            out.write(next);
            out.flush();
            return null;
        } catch (Exception e) {
            if (hadPrevious && previous != null) {
                try (OutputStream restore = openTruncated(resolver, target)) {
                    if (restore != null) {
                        restore.write(previous);
                        restore.flush();
                    }
                } catch (Exception ignored) {
                    Log.w(TAG, "could not restore " + uri);
                }
            }
            return e.toString();
        }
    }

    private static byte[] readAll(InputStream in) throws java.io.IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[1 << 16];
        int n;
        while ((n = in.read(buffer)) > 0) {
            out.write(buffer, 0, n);
        }
        return out.toByteArray();
    }

    /** A document opened for writing from its start: "wt" where the provider has it, else "w". */
    private static OutputStream openTruncated(ContentResolver resolver, Uri uri) throws Exception {
        try {
            return resolver.openOutputStream(uri, "wt");
        } catch (IllegalArgumentException | UnsupportedOperationException e) {
            return resolver.openOutputStream(uri, "w");
        }
    }

    private static void copy(InputStream in, OutputStream out) throws java.io.IOException {
        byte[] buffer = new byte[1 << 16];
        int n;
        while ((n = in.read(buffer)) > 0) {
            out.write(buffer, 0, n);
        }
        out.flush();
    }

    /** Remove a document the app created and did not write (an export that failed). */
    public static void deleteDocument(String uri) {
        Context context = application;
        if (context == null) {
            return;
        }
        try {
            DocumentsContract.deleteDocument(context.getContentResolver(), Uri.parse(uri));
        } catch (Exception e) {
            Log.w(TAG, "could not remove " + uri + ": " + e);
        }
    }

    // ---- The clipboard ----------------------------------------------------------------------------

    public static void setClipboard(String text) {
        SolidCraftActivity activity = current;
        if (activity == null) {
            return;
        }
        activity.runOnUiThread(() -> {
            ClipboardManager clipboard = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
            if (clipboard != null) {
                clipboard.setPrimaryClip(ClipData.newPlainText("SolidCraft", text));
            }
        });
    }

    /** The clipboard's text, or null. Android lets only the app in front read it. */
    public static String clipboard() {
        SolidCraftActivity activity = current;
        if (activity == null) {
            return null;
        }
        try {
            ClipboardManager clipboard = (ClipboardManager) activity.getSystemService(Context.CLIPBOARD_SERVICE);
            if (clipboard == null || !clipboard.hasPrimaryClip()) {
                return null;
            }
            ClipData clip = clipboard.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return null;
            }
            CharSequence text = clip.getItemAt(0).coerceToText(activity);
            return text == null ? null : text.toString();
        } catch (Exception e) {
            Log.w(TAG, "clipboard: " + e);
            return null;
        }
    }

    // ---- Leaving ----------------------------------------------------------------------------------

    /** The app was asked to quit (File > Exit): close the Activity, and with it the app. */
    public static void quit() {
        SolidCraftActivity activity = current;
        if (activity != null) {
            activity.runOnUiThread(activity::finishAndRemoveTask);
        }
    }

    // ---- Assistant foreground service -----------------------------------------------------------

    /**
     * Ask for POST_NOTIFICATIONS once (Android 13+). Denial does not block the foreground
     * service or the agent loop; only the finished-notification may be silent.
     */
    public static void ensureNotificationPermission() {
        if (Build.VERSION.SDK_INT < 33) {
            return;
        }
        SolidCraftActivity activity = current;
        if (activity == null || askedNotifications) {
            return;
        }
        askedNotifications = true;
        if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                == PackageManager.PERMISSION_GRANTED) {
            return;
        }
        activity.runOnUiThread(() -> activity.requestPermissions(
                new String[] {Manifest.permission.POST_NOTIFICATIONS},
                REQ_POST_NOTIFICATIONS));
    }

    /** Start or refresh the assistant foreground service (ongoing notification). */
    public static void assistantWorking(String step) {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        ensureNotificationPermission();
        AssistantService.startWorking(ctx, step);
    }

    public static void assistantProgress(String step) {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        AssistantService.updateProgress(ctx, step);
    }

    public static void assistantFinished(boolean ok, String summary) {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        AssistantService.finish(ctx, ok, summary);
    }

    public static void assistantApprovalNeeded(long id, String title) {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        ensureNotificationPermission();
        AssistantService.approvalNeeded(ctx, id, title);
    }

    public static void assistantClearApproval() {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        AssistantService.clearApproval(ctx);
    }

    public static void assistantClearFinished() {
        Context ctx = application;
        if (ctx == null) {
            return;
        }
        AssistantService.clearFinished(ctx);
    }

    /**
     * Notification Stop: cancel the HTTP/tool loop at once (native flag) and also queue the
     * event for the Rust side's usual path.
     */
    public static void requestAssistantStop() {
        try {
            nativeAssistantStop();
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "nativeAssistantStop not ready", e);
        }
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "assistant_stop");
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "assistant_stop", e);
        }
    }

    public static void requestAssistantApproval(long id, boolean allow) {
        try {
            nativeAssistantApproval(id, allow);
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "nativeAssistantApproval not ready", e);
        }
        try {
            JSONObject event = new JSONObject();
            event.put("kind", "assistant_approval");
            event.put("id", id);
            event.put("allow", allow);
            post(event);
        } catch (JSONException e) {
            Log.e(TAG, "assistant_approval", e);
        }
    }
}
