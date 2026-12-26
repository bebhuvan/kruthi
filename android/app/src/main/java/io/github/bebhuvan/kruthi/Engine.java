package io.github.bebhuvan.kruthi;

import android.content.Context;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.Process;
import android.view.Choreographer;
import android.view.Surface;

import java.io.File;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;

/**
 * Runs the app on a thread of its own, so that slow books never hold up the system. There is one
 * for as long as the process lives, whatever happens to the activity.
 */
final class Engine {
    /** Told about news on the main thread. */
    interface Listener {
        void onNews(String news);

        /** What is on the screen, for screen readers. */
        void onDescription(String description);

        void onFailure(Throwable failure);
    }

    private static Engine engine;

    private final HandlerThread thread =
            new HandlerThread("kruthi", Process.THREAD_PRIORITY_DISPLAY);
    private final Handler handler;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable tick = this::tick;

    // Used on the main thread only.
    private Listener listener;
    private String lastNews;
    private Throwable failure;

    // Used on the app's thread only.
    private long app;
    private Surface surface;
    private float scale = 1;
    private float[] insets = {0, 0, 0};
    private boolean isFrameDue;

    static synchronized Engine get(Context context) {
        if (engine == null) {
            engine = new Engine(context.getApplicationContext());
        }
        return engine;
    }

    static synchronized void wake() {
        if (engine != null) {
            engine.handler.post(engine.tick);
        }
    }

    private Engine(Context context) {
        Incoming.clearOld(context);
        thread.start();
        handler = new Handler(thread.getLooper());
        handler.post(
                () -> {
                    try {
                        app = Native.open(new File(context.getFilesDir(), "library").getPath());
                    } catch (RuntimeException | UnsatisfiedLinkError error) {
                        main.post(() -> fail(error));
                    }
                });
    }

    // ── From the main thread ─────────────────────────────────────────────────

    void setListener(Listener listener) {
        this.listener = listener;
        if (failure != null) {
            listener.onFailure(failure);
        } else if (lastNews != null) {
            listener.onNews(lastNews);
        }
    }

    /** A new activity can have signed in before the old one says goodbye. */
    void removeListener(Listener old) {
        if (listener == old) {
            listener = null;
        }
    }

    private void fail(Throwable error) {
        failure = error;
        if (listener != null) {
            listener.onFailure(error);
        }
    }

    interface Work {
        void run(long app);
    }

    /** Do something with the app, and draw it again. */
    void run(Work work) {
        handler.post(
                () -> {
                    if (app != 0) {
                        work.run(app);
                        changed();
                    }
                });
    }

    void setSurface(Surface surface, float scale) {
        handler.post(
                () -> {
                    this.surface = surface;
                    this.scale = scale;
                    changed();
                });
    }

    /**
     * Returns once nothing is drawn on it any more, as it goes away after that. That of another
     * activity stays.
     */
    void removeSurface(Surface old) {
        CountDownLatch done = new CountDownLatch(1);
        handler.postAtFrontOfQueue(
                () -> {
                    if (surface == old) {
                        surface = null;
                    }
                    done.countDown();
                });
        boolean interrupted = false;
        while (true) {
            try {
                done.await();
                break;
            } catch (InterruptedException e) {
                interrupted = true;
            }
        }
        if (interrupted) {
            Thread.currentThread().interrupt();
        }
    }

    /** Whether somebody listens to what is on the screen. */
    void setDescribed(boolean isDescribed) {
        run(it -> Native.setDescribed(it, isDescribed));
    }

    void setInsets(float[] insets) {
        handler.post(
                () -> {
                    if (!Arrays.equals(this.insets, insets)) {
                        this.insets = insets;
                        changed();
                    }
                });
    }

    // ── On the app's thread ──────────────────────────────────────────────────

    private void changed() {
        if (surface != null && app != 0 && !isFrameDue) {
            isFrameDue = true;
            Choreographer.getInstance().postFrameCallback(this::draw);
        }
        tellNews();
        planTick();
    }

    private void draw(long time) {
        isFrameDue = false;
        if (surface == null || !surface.isValid()) {
            return;
        }
        if (Native.draw(app, surface, scale, insets)) {
            changed();
        } else {
            tellNews();
            describe();
            planTick();
        }
    }

    private void tick() {
        if (app != 0) {
            Native.tick(app);
            changed();
        }
    }

    private void planTick() {
        if (app == 0) {
            return;
        }
        int wait = Native.tick(app);
        handler.removeCallbacks(tick);
        if (wait >= 0) {
            handler.postDelayed(tick, wait);
        }
    }

    private void describe() {
        String description = Native.describe(app, scale);
        if (description != null) {
            main.post(
                    () -> {
                        if (listener != null) {
                            listener.onDescription(description);
                        }
                    });
        }
    }

    private void tellNews() {
        String news = app == 0 ? null : Native.news(app);
        if (news != null) {
            main.post(
                    () -> {
                        if (listener != null) {
                            listener.onNews(news);
                        }
                        lastNews = MainActivity.withoutRequests(news);
                    });
        }
    }
}
