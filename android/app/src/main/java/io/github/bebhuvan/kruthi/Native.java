package io.github.bebhuvan.kruthi;

import android.view.Surface;

/**
 * The app itself, in Rust (crates/kruthi-android). Everything here but {@link #wake} is called on
 * the thread of {@link Engine}, and on no other.
 */
final class Native {
    static final int DOWN = 0;
    static final int MOVE = 1;
    static final int UP = 2;
    static final int CANCEL = 3;

    static {
        System.loadLibrary("kruthi");
    }

    private Native() {}

    /** Open the library in {@code root}, and return a handle for the other calls. */
    static native long open(String root);

    /**
     * Draw a frame. {@code insets} are the heights of the top bar, the bottom bar and the keyboard
     * in pixels. Returns whether another frame should follow at once.
     */
    static native boolean draw(long app, Surface surface, float scale, float[] insets);

    static native void touch(long app, int kind, float x, float y, float seconds);

    /** Go back. Returns false if there is nowhere to go back to in the app. */
    static native boolean back(long app);

    static native void type(long app, String text, int caret);

    static native void enter(long app);

    /** Add books, with one path on each line. */
    static native void add(long app, String files);

    /** Add a dictionary file that was chosen for looking up words. */
    static native void dictionary(long app, String file);

    static native void cover(long app, String book, String file);

    /** Open the book that was read last. Only the first call since the app was opened does. */
    static native void resume(long app);

    static native void pause(long app);

    /** Take in finished work. Returns the milliseconds until the next call is due, or -1. */
    static native int tick(long app);

    /** What has changed about the screen and what the app asks for, as JSON, or null. */
    static native String news(long app);

    // How the speaking of a sentence ended.
    static final int DONE = 0;
    static final int NO_VOICE = 1;
    static final int FAILED = 2;
    static final int STOPPED = 3;

    /** A sentence that the app asked for has ended. */
    static native void spoken(long app, int id, int how);

    /** Whether to describe what is on the screen, which takes a little longer to draw. */
    static native void setDescribed(long app, boolean isDescribed);

    /** What was last drawn, as JSON, or null if it is the same as before or nobody listens. */
    static native String describe(long app, float scale);

    /** Press what was described with this id. */
    static native void pressNode(long app, String id);

    /** Called from other threads when some work has finished. */
    @SuppressWarnings("unused")
    private static void wake() {
        Engine.wake();
    }
}
