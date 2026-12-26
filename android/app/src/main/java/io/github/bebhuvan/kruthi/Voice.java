package io.github.bebhuvan.kruthi;

import android.content.Context;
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
    private final Context context;
    private final Engine engine;
    private final Handler main = new Handler(Looper.getMainLooper());

    private TextToSpeech speech;
    private boolean isReady;
    /** Waits until the voices are there, which can take a second. */
    private Runnable waiting;

    Voice(Context context, Engine engine) {
        this.context = context.getApplicationContext();
        this.engine = engine;
    }

    void say(int id, String text, String language, float pace) {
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
            tell(id, false);
            return;
        }
        speech.setSpeechRate(pace);
        if (speech.speak(text, TextToSpeech.QUEUE_FLUSH, null, String.valueOf(id))
                != TextToSpeech.SUCCESS) {
            tell(id, false);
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
            tell(id, false);
            return;
        }
        isReady = true;
        speech.setOnUtteranceProgressListener(new UtteranceProgressListener() {
            @Override
            public void onStart(String id) {}

            @Override
            public void onDone(String id) {
                tell(Integer.parseInt(id), true);
            }

            @Override
            @SuppressWarnings("deprecation")
            public void onError(String id) {
                tell(Integer.parseInt(id), false);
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

    private void tell(int id, boolean isSpoken) {
        engine.run(app -> Native.spoken(app, id, isSpoken));
    }

    void hush() {
        waiting = null;
        if (speech != null) {
            speech.stop();
        }
    }

    void close() {
        waiting = null;
        if (speech != null) {
            speech.shutdown();
            speech = null;
            isReady = false;
        }
    }
}
