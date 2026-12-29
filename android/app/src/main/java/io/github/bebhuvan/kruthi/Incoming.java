package io.github.bebhuvan.kruthi;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** Copies files that other apps lend us to a place where the app can read them. */
final class Incoming {
    /** One at a time, in the order in which they were chosen. */
    private static final ExecutorService COPIER = Executors.newSingleThreadExecutor();

    /** In bytes. More than the app would open, so that nothing else can fill the phone. */
    private static final long LARGEST_BOOK = 1L << 30;
    private static final long LARGEST_PICTURE = 200L << 20;

    private Incoming() {}

    static void addBooks(Context context, List<Uri> files) {
        Context app = context.getApplicationContext();
        COPIER.execute(
                () -> {
                    StringBuilder paths = new StringBuilder();
                    for (Uri file : files) {
                        paths.append(copyBook(app, file).getPath()).append('\n');
                    }
                    Engine.get(app).run(it -> Native.add(it, paths.toString()));
                });
    }

    static void addDictionary(Context context, Uri file) {
        Context app = context.getApplicationContext();
        COPIER.execute(
                () -> {
                    File copy = copyBook(app, file);
                    Engine.get(app).run(it -> Native.dictionary(it, copy.getPath()));
                });
    }

    static void addCover(Context context, String book, Uri picture) {
        Context app = context.getApplicationContext();
        COPIER.execute(
                () -> {
                    File copy = new File(folder(app), UUID.randomUUID() + ".picture");
                    try {
                        copy(app, picture, copy, LARGEST_PICTURE);
                    } catch (IOException | RuntimeException e) {
                        // The app says that it cannot read the picture, as the file is not there.
                        copy.delete();
                    }
                    Engine.get(app).run(it -> Native.cover(it, book, copy.getPath()));
                });
    }

    /** Where files are copied to on their way into the library, which then deletes the books. */
    private static File folder(Context context) {
        File folder = new File(context.getCacheDir(), "incoming");
        folder.mkdirs();
        return folder;
    }

    /** Delete pictures that were used, and what was left if the app was stopped on the way. */
    static void clearOld(Context context) {
        COPIER.execute(() -> delete(folder(context)));
    }

    private static void delete(File file) {
        File[] inside = file.listFiles();
        for (int i = 0; inside != null && i < inside.length; i++) {
            delete(inside[i]);
        }
        file.delete();
    }

    /** A file that cannot be copied is not there afterwards, and the app says so by its name. */
    private static File copyBook(Context context, Uri uri) {
        // In a folder of its own, as two books can have the same name.
        File folder = new File(folder(context), UUID.randomUUID().toString());
        folder.mkdirs();
        File file = new File(folder, name(context, uri) + ".epub");
        try {
            copy(context, uri, file, LARGEST_BOOK);
        } catch (IOException | RuntimeException e) {
            file.delete();
        }
        return file;
    }

    private static void copy(Context context, Uri uri, File to, long largest)
            throws IOException {
        // Another app could name one of our own files here.
        if (!ContentResolver.SCHEME_CONTENT.equals(uri.getScheme())) {
            throw new IOException("not a shared file");
        }
        try (InputStream in = context.getContentResolver().openInputStream(uri);
                OutputStream out = new FileOutputStream(to)) {
            if (in == null) {
                throw new IOException("nothing to read");
            }
            byte[] buffer = new byte[1 << 16];
            long size = 0;
            int count;
            while ((count = in.read(buffer)) > 0) {
                size += count;
                if (size > largest) {
                    throw new IOException("too large");
                }
                out.write(buffer, 0, count);
            }
        }
    }

    /** What the person knows the file as, made safe, as another app chose it. */
    private static String name(Context context, Uri uri) {
        String name = null;
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor cursor =
                context.getContentResolver().query(uri, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.getString(0);
            }
        } catch (RuntimeException e) {
            // Some apps do not answer.
        }
        if (name == null) {
            return "The file";
        }
        name = name.replaceFirst("(?i)\\.epub$", "").replaceAll("[/\\\\\\p{Cntrl}]", " ").trim();
        // File names hold up to 255 bytes, and a letter can take four.
        name = name.codePointCount(0, name.length()) > 50
                ? name.substring(0, name.offsetByCodePoints(0, 50))
                : name;
        return name.isEmpty() || name.startsWith(".") ? "The file" : name;
    }
}
