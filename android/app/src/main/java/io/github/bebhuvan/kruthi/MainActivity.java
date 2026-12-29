package io.github.bebhuvan.kruthi;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.Toast;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

/** The window: shows what the app draws, and does what only the system can. */
public final class MainActivity extends Activity implements Engine.Listener {
    private static final int PICK_BOOKS = 1;
    private static final int PICK_PICTURE = 2;
    private static final int SAVE_TEXT = 3;
    private static final int PICK_DICTIONARY = 4;
    private static final String KEY_BOOK = "book";
    /** How long an open book stays lit without a touch, before the phone's own sleep takes over. */
    private static final long KEEP_AWAKE_MS = 5 * 60 * 1000L;

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final Runnable letSleep = this::letSleep;

    private Engine engine;
    private SurfaceView screen;
    private Typing typing;
    private Described described;
    private Voice voice;
    private Object back;
    private String pictureFor;

    private String field;
    private boolean isReading;
    private boolean isBookOpen;
    private boolean isAloud;
    private boolean isDark;
    private boolean canGoBack;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        engine = Engine.get(this);
        if (state != null) {
            pictureFor = state.getString(KEY_BOOK);
        }
        // The library on a phone is made to be held upright. Larger screens turn as they like.
        if (getResources().getConfiguration().smallestScreenWidthDp < 600) {
            setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT);
        }
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
        } else {
            getWindow().getDecorView().setSystemUiVisibility(oldFlags());
        }
        if (Build.VERSION.SDK_INT >= 28) {
            // Beside the camera too, where the app leaves room itself.
            WindowManager.LayoutParams window = getWindow().getAttributes();
            window.layoutInDisplayCutoutMode = Build.VERSION.SDK_INT >= 30
                    ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                    : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(window);
        }

        screen = new SurfaceView(this);
        screen.getHolder().addCallback(new Shown());
        screen.setOnTouchListener(this::touch);
        typing = new Typing(this);
        FrameLayout frame = new FrameLayout(this);
        frame.addView(typing, new FrameLayout.LayoutParams(1, 1));
        frame.addView(screen);
        frame.setOnApplyWindowInsetsListener(this::applyInsets);
        setContentView(frame);

        engine.setListener(this);
        described = new Described(screen, engine);
        voice = new Voice(this, engine);
        // From the list of recent apps comes the intent of long ago, whose file was already taken.
        boolean isOld =
                (getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0;
        if (state != null || isOld || !take(getIntent())) {
            engine.run(Native::resume);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        take(intent);
    }

    @Override
    protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putString(KEY_BOOK, pictureFor);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (isBookOpen || isAloud) {
            keepAwake();
        }
    }

    @Override
    protected void onPause() {
        super.onPause();
        mainHandler.removeCallbacks(letSleep);
        if (screen != null) {
            screen.setKeepScreenOn(false);
        }
        engine.run(Native::pause);
    }

    @Override
    protected void onDestroy() {
        mainHandler.removeCallbacks(letSleep);
        engine.removeListener(this);
        described.close();
        voice.close();
        super.onDestroy();
    }

    // ── What the app draws ───────────────────────────────────────────────────

    private final class Shown implements SurfaceHolder.Callback {
        @Override
        public void surfaceCreated(SurfaceHolder holder) {}

        @Override
        public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
            engine.setSurface(holder.getSurface(), getResources().getDisplayMetrics().density);
        }

        @Override
        public void surfaceDestroyed(SurfaceHolder holder) {
            engine.removeSurface(holder.getSurface());
        }
    }

    private WindowInsets applyInsets(View view, WindowInsets all) {
        float top;
        float bottom;
        float keyboard;
        if (Build.VERSION.SDK_INT >= 30) {
            // The same whether or not the bars are hidden, so that pages stay as they are.
            Insets bars = all.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            top = bars.top;
            bottom = bars.bottom;
            keyboard = all.getInsets(WindowInsets.Type.ime()).bottom;
        } else {
            top = all.getStableInsetTop();
            bottom = all.getStableInsetBottom();
            int below = all.getSystemWindowInsetBottom();
            keyboard = below > bottom ? below : 0;
        }
        engine.setInsets(new float[] {top, bottom, keyboard});
        return all;
    }

    private boolean touch(View view, MotionEvent event) {
        int kind;
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                kind = Native.DOWN;
                break;
            case MotionEvent.ACTION_MOVE:
                kind = Native.MOVE;
                break;
            case MotionEvent.ACTION_UP:
                kind = Native.UP;
                break;
            case MotionEvent.ACTION_CANCEL:
            case MotionEvent.ACTION_POINTER_DOWN:
                // One finger does everything.
                kind = Native.CANCEL;
                break;
            default:
                return true;
        }
        float scale = getResources().getDisplayMetrics().density;
        float x = event.getX() / scale;
        float y = event.getY() / scale;
        // Counted from the first touch, as a float cannot hold the time since the phone started.
        float seconds = (event.getEventTime() - event.getDownTime()) / 1000f;
        if (isBookOpen && !isAloud) {
            keepAwake();
        }
        engine.run(app -> Native.touch(app, kind, x, y, seconds));
        return true;
    }

    /** Keep the page lit while it is read, and let the phone sleep if it is left untouched. */
    private void keepAwake() {
        mainHandler.removeCallbacks(letSleep);
        if (screen == null) {
            return;
        }
        if (isAloud) {
            screen.setKeepScreenOn(true);
        } else if (isBookOpen) {
            screen.setKeepScreenOn(true);
            mainHandler.postDelayed(letSleep, KEEP_AWAKE_MS);
        } else {
            screen.setKeepScreenOn(false);
        }
    }

    private void letSleep() {
        if (!isAloud && screen != null) {
            screen.setKeepScreenOn(false);
        }
    }

    // ── What the app wants ───────────────────────────────────────────────────

    /** For an activity that comes later, which must not answer requests a second time. */
    static String withoutRequests(String news) {
        try {
            return new JSONObject(news).put("requests", new JSONArray()).toString();
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    @Override
    public void onFailure(Throwable failure) {
        Toast.makeText(this, getString(R.string.failed, failure.getMessage()), Toast.LENGTH_LONG)
                .show();
    }

    @Override
    public void onDescription(String description) {
        described.show(description);
    }

    @Override
    public void onNews(String text) {
        try {
            JSONObject news = new JSONObject(text);
            setBars(news.getBoolean("isReading"), news.getBoolean("isDark"));
            setCanGoBack(news.getBoolean("canGoBack"));
            boolean wasBookOpen = this.isBookOpen;
            boolean wasAloud = this.isAloud;
            this.isBookOpen = news.optBoolean("isBookOpen", false);
            this.isAloud = news.getBoolean("isAloud");
            if (this.isBookOpen != wasBookOpen || this.isAloud != wasAloud) {
                keepAwake();
            }
            setField(
                    news.isNull("field") ? null : news.getString("field"),
                    news.optString("text", ""));
            JSONArray requests = news.getJSONArray("requests");
            for (int i = 0; i < requests.length(); i++) {
                answer(requests.getJSONObject(i));
            }
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
    }

    private void answer(JSONObject request) throws JSONException {
        switch (request.getString("kind")) {
            case "files":
                // Many apps do not know what an EPUB is, and call it any kind of file.
                Intent books = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*")
                        .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {
                            "application/epub+zip", "application/octet-stream", "application/zip"
                        })
                        .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                start(books, PICK_BOOKS);
                break;
            case "dictionary":
                Intent dictionary = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*");
                start(dictionary, PICK_DICTIONARY);
                break;
            case "picture":
                pictureFor = request.getString("book");
                Intent picture = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("image/*");
                start(picture, PICK_PICTURE);
                break;
            case "address":
                open(request.getString("address"));
                break;
            case "copy":
                ClipboardManager clipboard =
                        (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
                clipboard.setPrimaryClip(ClipData.newPlainText(null, request.getString("text")));
                break;
            case "save":
                if (!keep(request.getString("text"))) {
                    Toast.makeText(this, R.string.not_saved, Toast.LENGTH_LONG).show();
                    break;
                }
                Intent file = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("text/markdown")
                        .putExtra(Intent.EXTRA_TITLE, request.getString("name"));
                start(file, SAVE_TEXT);
                break;
            case "say":
                voice.say(
                        request.getInt("id"),
                        request.getString("text"),
                        request.getString("language"),
                        request.getInt("pace") / 100f);
                break;
            case "hush":
                voice.hush();
                break;
            case "caught":
                screen.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
                break;
            case "caret":
                typing.moveCaret(request.getInt("at"));
                if (field != null) {
                    InputMethodManager keyboard =
                            (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
                    keyboard.showSoftInput(typing, 0);
                }
                break;
            default:
                break;
        }
    }

    /**
     * Where text waits while the person chooses a file for it. The system can stop the app
     * meanwhile, so it is not only kept in memory.
     */
    private static File textToSave(Context context) {
        return new File(context.getNoBackupFilesDir(), "text-to-save");
    }

    private boolean keep(String text) {
        try (OutputStream out = new FileOutputStream(textToSave(this))) {
            out.write(text.getBytes(StandardCharsets.UTF_8));
            return true;
        } catch (IOException e) {
            return false;
        }
    }

    /** Write the text to the file that the person has chosen, away from the main thread. */
    private void save(Uri file) {
        Context app = getApplicationContext();
        new Thread(() -> {
            File text = textToSave(app);
            try (InputStream in = new FileInputStream(text);
                    OutputStream out = app.getContentResolver().openOutputStream(file, "wt")) {
                if (out == null) {
                    throw new IOException("nowhere to write to");
                }
                byte[] buffer = new byte[1 << 16];
                int count;
                while ((count = in.read(buffer)) > 0) {
                    out.write(buffer, 0, count);
                }
                text.delete();
            } catch (IOException | RuntimeException e) {
                new Handler(Looper.getMainLooper()).post(() ->
                        Toast.makeText(app, R.string.not_saved, Toast.LENGTH_LONG).show());
            }
        }).start();
    }

    private void start(Intent intent, int code) {
        try {
            startActivityForResult(intent, code);
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, R.string.no_app, Toast.LENGTH_LONG).show();
        }
    }

    /**
     * Open an address from a book in the app that is meant for it. The app only passes on addresses
     * that are safe to open. This looks again, as they come from a file that anyone can have made.
     */
    private void open(String address) {
        Uri uri = Uri.parse(address);
        String scheme = uri.getScheme() == null ? "" : uri.getScheme().toLowerCase(java.util.Locale.ROOT);
        String action;
        switch (scheme) {
            case "http":
            case "https":
                action = Intent.ACTION_VIEW;
                break;
            case "mailto":
                action = Intent.ACTION_SENDTO;
                break;
            case "tel":
                action = Intent.ACTION_DIAL;
                break;
            default:
                return;
        }
        try {
            startActivity(new Intent(action, uri));
        } catch (ActivityNotFoundException e) {
            Toast.makeText(this, R.string.no_app, Toast.LENGTH_LONG).show();
        }
    }

    @Override
    protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (result != RESULT_OK || data == null) {
            return;
        }
        List<Uri> files = filesIn(data);
        if (code == PICK_BOOKS && !files.isEmpty()) {
            Incoming.addBooks(this, files);
        } else if (code == PICK_DICTIONARY && !files.isEmpty()) {
            Incoming.addDictionary(this, files.get(0));
        } else if (code == PICK_PICTURE && !files.isEmpty() && pictureFor != null) {
            Incoming.addCover(this, pictureFor, files.get(0));
        } else if (code == SAVE_TEXT && !files.isEmpty()) {
            save(files.get(0));
        }
    }

    /**
     * Books that another app sent, or that were opened from a list of files. Returns whether there
     * were any.
     */
    private boolean take(Intent intent) {
        String action = intent == null ? null : intent.getAction();
        if (Intent.ACTION_VIEW.equals(action)
                || Intent.ACTION_SEND.equals(action)
                || Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            List<Uri> files = filesIn(intent);
            if (!files.isEmpty()) {
                Incoming.addBooks(this, files);
                return true;
            }
        }
        return false;
    }

    private static List<Uri> filesIn(Intent intent) {
        List<Uri> files = new ArrayList<>();
        ClipData clip = intent.getClipData();
        for (int i = 0; clip != null && i < clip.getItemCount(); i++) {
            Uri uri = clip.getItemAt(i).getUri();
            if (uri != null) {
                files.add(uri);
            }
        }
        if (files.isEmpty() && intent.getData() != null) {
            files.add(intent.getData());
        }
        return files;
    }

    // ── The system's bars, and going back ────────────────────────────────────

    private void setBars(boolean isReading, boolean isDark) {
        if (this.isReading == isReading && this.isDark == isDark) {
            return;
        }
        this.isReading = isReading;
        this.isDark = isDark;
        if (Build.VERSION.SDK_INT < 30) {
            getWindow().getDecorView().setSystemUiVisibility(oldFlags());
            return;
        }
        WindowInsetsController bars = getWindow().getInsetsController();
        if (bars == null) {
            return;
        }
        int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
        bars.setSystemBarsAppearance(isDark ? 0 : light, light);
        bars.setSystemBarsBehavior(
                WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        if (isReading) {
            bars.hide(WindowInsets.Type.systemBars());
        } else {
            bars.show(WindowInsets.Type.systemBars());
        }
    }

    /** The same for Android 10 and earlier. */
    private int oldFlags() {
        int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
        if (!isDark) {
            flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
                    | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
        }
        if (isReading) {
            flags |= View.SYSTEM_UI_FLAG_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                    | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY;
        }
        return flags;
    }

    private void setCanGoBack(boolean canGoBack) {
        this.canGoBack = canGoBack;
        if (Build.VERSION.SDK_INT < 33) {
            return;
        }
        // Only while there is somewhere to go, so that the system can show what comes after.
        OnBackInvokedDispatcher dispatcher = getOnBackInvokedDispatcher();
        if (canGoBack && back == null) {
            OnBackInvokedCallback callback = this::goBack;
            dispatcher.registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
            back = callback;
        } else if (!canGoBack && back != null) {
            dispatcher.unregisterOnBackInvokedCallback((OnBackInvokedCallback) back);
            back = null;
        }
    }

    private void goBack() {
        if (isBookOpen && !isAloud) {
            keepAwake();
        }
        engine.run(Native::back);
    }

    /** Android 12 and earlier. Later ones use the callback above. */
    @Override
    @SuppressLint("GestureBackNavigation")
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        if (canGoBack) {
            goBack();
        } else {
            super.onBackPressed();
        }
    }

    // ── Typing ───────────────────────────────────────────────────────────────

    private void setField(String field, String text) {
        if (Objects.equals(this.field, field)) {
            return;
        }
        this.field = field;
        InputMethodManager keyboard =
                (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
        if (field == null) {
            keyboard.hideSoftInputFromWindow(typing.getWindowToken(), 0);
            typing.clearFocus();
        } else {
            typing.start(field, text);
            keyboard.restartInput(typing);
            keyboard.showSoftInput(typing, 0);
        }
    }

    /**
     * Takes what is typed, for the app to draw. It is never seen itself. The system's own text field
     * is used because every keyboard works with it, in Kannada as well as in English.
     */
    private final class Typing extends EditText implements TextWatcher {
        private boolean isStarting;

        Typing(Context context) {
            super(context);
            setAlpha(0);
            setBackground(null);
            setPadding(0, 0, 0, 0);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            setImeOptions(EditorInfo.IME_ACTION_DONE
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN);
            addTextChangedListener(this);
            setOnEditorActionListener((view, action, event) -> {
                engine.run(Native::enter);
                return true;
            });
        }

        void start(String field, String text) {
            isStarting = true;
            int kind = InputType.TYPE_CLASS_TEXT;
            if (field.startsWith("find")) {
                kind |= InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            } else if (field.equals("note")) {
                kind |= InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
                        | InputType.TYPE_TEXT_FLAG_AUTO_CORRECT;
            } else {
                kind |= InputType.TYPE_TEXT_FLAG_CAP_WORDS;
            }
            setInputType(kind);
            setText(text);
            setSelection(getText().length());
            isStarting = false;
            requestFocus();
        }

        void moveCaret(int at) {
            setSelection(Math.min(at, getText().length()));
        }

        @Override
        protected void onSelectionChanged(int start, int end) {
            super.onSelectionChanged(start, end);
            send();
        }

        @Override
        public void afterTextChanged(Editable text) {
            send();
        }

        private void send() {
            // Called by the constructor above this one too, before there is anything to send to.
            if (isStarting || engine == null || field == null || getText() == null) {
                return;
            }
            String text = getText().toString();
            int caret = Math.max(getSelectionEnd(), 0);
            if (isBookOpen && !isAloud) {
                keepAwake();
            }
            engine.run(app -> Native.type(app, text, caret));
        }

        @Override
        public void beforeTextChanged(CharSequence text, int start, int count, int after) {}

        @Override
        public void onTextChanged(CharSequence text, int start, int before, int count) {}
    }
}
