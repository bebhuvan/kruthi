package io.github.bebhuvan.kruthi;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.os.Handler;
import android.os.Looper;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;

import java.util.Locale;
import java.util.Set;

/**
 * Reads aloud with the voices of the phone, and only with those that are on it: some voices send
 * what they say over the internet. Used on the main thread only.
 */
final class Voice {
    private static final AudioAttributes SPOKEN = new AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_MEDIA)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build();

    private final Context context;
    private final Engine engine;
    private final Handler main = new Handler(Looper.getMainLooper());

    private TextToSpeech speech;
    private boolean isReady;
    /** Waits until the voices are there, which can take a second. */
    private Runnable waiting;

    /** The sentence that was asked for last, or -1 once it has ended. */
    private int current = -1;
    private final AudioManager audio;
    private final AudioFocusRequest focus;
    private boolean hasFocus;
    /** Headphones were pulled out, and the room would hear the book. */
    private final BroadcastReceiver unplugged = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            interrupt();
        }
    };

    Voice(Context context, Engine engine) {
        this.context = context.getApplicationContext();
        this.engine = engine;
        audio = (AudioManager) this.context.getSystemService(Context.AUDIO_SERVICE);
        focus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(SPOKEN)
                .setOnAudioFocusChangeListener(change -> {
                    // A call, or another app that plays something.
                    if (change == AudioManager.AUDIOFOCUS_LOSS
                            || change == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                        interrupt();
                    }
                }, main)
                .build();
    }

    void say(int id, String text, String language, float pace) {
        current = id;
        if (speech == null) {
            waiting = () -> say(id, text, language, pace);
            // It can answer before there is a value to use, so it is looked at afterwards.
            speech = new TextToSpeech(context, status -> main.post(() -> ready(id, status)));
            return;
        }
        if (!isReady) {
            waiting = () -> say(id, text, language, pace);
            return;
        }
        android.speech.tts.Voice voice = voiceFor(language);
        if (voice == null || speech.setVoice(voice) != TextToSpeech.SUCCESS) {
            tell(id, Native.NO_VOICE);
            return;
        }
        if (!takeFocus()) {
            tell(id, Native.STOPPED);
            return;
        }
        speech.setSpeechRate(pace);
        if (speech.speak(text, TextToSpeech.QUEUE_FLUSH, null, String.valueOf(id))
                != TextToSpeech.SUCCESS) {
            tell(id, Native.FAILED);
        }
    }

    /** Returns false during a call. */
    private boolean takeFocus() {
        if (!hasFocus) {
            hasFocus = audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
            if (hasFocus) {
                context.registerReceiver(
                        unplugged, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
            }
        }
        return hasFocus;
    }

    private void leaveFocus() {
        if (hasFocus) {
            hasFocus = false;
            audio.abandonAudioFocusRequest(focus);
            context.unregisterReceiver(unplugged);
        }
    }

    /** Stop because of something outside the app, and tell it. */
    private void interrupt() {
        int id = current;
        hush();
        if (id != -1) {
            tell(id, Native.STOPPED);
        }
    }

    private void ready(int id, int status) {
        if (speech == null) {
            return; // Closed meanwhile.
        }
        if (status != TextToSpeech.SUCCESS) {
            waiting = null;
            speech.shutdown();
            speech = null;
            // There is nothing on this phone that speaks.
            tell(id, Native.NO_VOICE);
            return;
        }
        isReady = true;
        speech.setAudioAttributes(SPOKEN);
        speech.setOnUtteranceProgressListener(new UtteranceProgressListener() {
            @Override
            public void onStart(String id) {}

            @Override
            public void onDone(String id) {
                tell(Integer.parseInt(id), Native.DONE);
            }

            @Override
            @SuppressWarnings("deprecation")
            public void onError(String id) {
                tell(Integer.parseInt(id), Native.FAILED);
            }
        });
        if (waiting != null) {
            Runnable next = waiting;
            waiting = null;
            next.run();
        }
    }

    /** The best voice on the phone for a language, or null. */
    private android.speech.tts.Voice voiceFor(String language) {
        android.speech.tts.Voice usual = speech.getDefaultVoice();
        if (usual != null && fits(usual, language)) {
            return usual;
        }
        android.speech.tts.Voice best = null;
        Set<android.speech.tts.Voice> all = speech.getVoices();
        if (all != null) {
            for (android.speech.tts.Voice voice : all) {
                if (fits(voice, language)
                        && (best == null || voice.getQuality() > best.getQuality())) {
                    best = voice;
                }
            }
        }
        return best;
    }

    private static boolean fits(android.speech.tts.Voice voice, String language) {
        // Some engines have codes of three letters.
        Locale locale = voice.getLocale();
        boolean isSame = locale.getLanguage().equals(language)
                || locale.getLanguage().equals(new Locale(language).getISO3Language());
        return isSame
                && !voice.isNetworkConnectionRequired()
                && !voice.getFeatures().contains(TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED);
    }

    private void tell(int id, int how) {
        engine.run(app -> Native.spoken(app, id, how));
    }

    void hush() {
        waiting = null;
        current = -1;
        leaveFocus();
        if (speech != null) {
            speech.stop();
        }
    }

    void close() {
        // The app goes on without this activity, and would wait for the end of the sentence.
        interrupt();
        if (speech != null) {
            speech.shutdown();
            speech = null;
            isReady = false;
        }
    }
}
