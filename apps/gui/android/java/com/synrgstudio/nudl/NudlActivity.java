// nudl's Android activity: a NativeActivity running libnudl_gui.so (the Rust
// app, `apps/gui/src/android.rs`), plus what needs Java: the system file
// picker, models opened or shared from other apps, saving to Downloads and
// the share sheet, and installing an update (`apps/gui/src/update/phone.rs`). Models are copied into files/inbox (written as ".name",
// renamed when complete); the Rust side polls that folder. A pairing link (nudl://pair?..., the PC's QR code scanned with the
// system camera) goes to files/pair-ticket the same way (`apps/gui/src/remote.rs`); it holds a secret: never log it.
// "Leer QR" is the app's own camera view (QrScanner, `apps/gui/src/scan.rs`): the permission is asked here.

package com.synrgstudio.nudl;

import android.app.NativeActivity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Environment;
import android.os.VibrationEffect;
import android.os.Vibrator;
import android.provider.MediaStore;
import android.provider.Settings;
import android.provider.OpenableColumns;
import android.Manifest;
import android.util.Log;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;

public class NudlActivity extends NativeActivity {
    private static final String TAG = "nudl";
    private static final int PICK = 41;
    private static final int CAMERA_ASK = 42;
    private QrScanner scanner;
    // The scanner is shown (UI thread only): the camera reopens on resume.
    private boolean scanWanted;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) {
            receive(getIntent());
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        receive(intent);
    }

    @Override
    protected void onPause() {
        // The camera is released whenever nudl is not in front.
        if (scanner != null) {
            scanner.close();
        }
        super.onPause();
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (scanWanted && checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            scanner().open();
        }
    }

    private QrScanner scanner() {
        if (scanner == null) {
            scanner = new QrScanner(this);
        }
        return scanner;
    }

    /** Called from Rust at start: the class whose native methods it registers. */
    public Class<?> scannerClass() {
        return QrScanner.class;
    }

    /** Called from Rust: "Leer QR" shows; the camera opens, asking for the permission the first time. */
    public void startScan() {
        runOnUiThread(() -> {
            scanWanted = true;
            if (!getPackageManager().hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)) {
                QrScanner.state(QrScanner.NO_CAMERA, "");
            } else if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                scanner().open();
            } else {
                requestPermissions(new String[] {Manifest.permission.CAMERA}, CAMERA_ASK);
            }
        });
    }

    /** Called from Rust: the scanner closed; `found`: a code was read (a short vibration). */
    public void stopScan(final boolean found) {
        runOnUiThread(() -> {
            scanWanted = false;
            if (scanner != null) {
                scanner.close();
            }
            if (found) {
                vibrate();
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void vibrate() {
        try {
            Vibrator v = (Vibrator) getSystemService(Context.VIBRATOR_SERVICE);
            if (v != null && v.hasVibrator()) {
                v.vibrate(VibrationEffect.createOneShot(60, VibrationEffect.DEFAULT_AMPLITUDE));
            }
        } catch (Exception e) {
            Log.w(TAG, "no vibration", e);
        }
    }

    @Override
    public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request != CAMERA_ASK || !scanWanted) {
            return;
        }
        if (results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED) {
            scanner().open();
        } else {
            QrScanner.state(QrScanner.DENIED, "");
        }
    }

    /** Called from Rust: nudl's page in Android's settings (to allow the camera). */
    public void openAppSettings() {
        runOnUiThread(() -> {
            Intent open = new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName()));
            try {
                startActivity(open);
            } catch (Exception e) {
                Log.e(TAG, "no app settings", e);
            }
        });
    }

    /** "Abrir con" (VIEW) or "Compartir" (SEND, SEND_MULTIPLE) from another app. */
    @SuppressWarnings("deprecation")
    private void receive(Intent intent) {
        if (intent == null) {
            return;
        }
        String action = intent.getAction();
        String scheme = intent.getData() == null ? null : intent.getData().getScheme();
        if (Intent.ACTION_VIEW.equals(action) && "nudl".equals(scheme)) {
            writePairTicket(intent.getData().toString());
        } else if (Intent.ACTION_VIEW.equals(action) && ("bambustudio".equalsIgnoreCase(scheme) || "bambustudioopen".equalsIgnoreCase(scheme))) {
            writeWhole("makerworld-link", intent.getData().toString());
        } else if (Intent.ACTION_VIEW.equals(action) && intent.getData() != null) {
            copyToInbox(java.util.Collections.singletonList(intent.getData()));
        } else if (Intent.ACTION_SEND.equals(action)) {
            Uri uri = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            if (uri != null) {
                copyToInbox(java.util.Collections.singletonList(uri));
            }
        } else if (Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            java.util.ArrayList<Uri> uris = intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (uris != null) {
                copyToInbox(uris);
            }
        }
    }

    /** A pairing link for the Rust side: files/pair-ticket, written whole (".pair-ticket", then renamed). */
    private void writePairTicket(String ticket) {
        File part = new File(getFilesDir(), ".pair-ticket");
        try (OutputStream out = new FileOutputStream(part)) {
            out.write(ticket.getBytes(java.nio.charset.StandardCharsets.UTF_8));
        } catch (Exception e) {
            Log.e(TAG, "cannot keep the pairing link", e);
            part.delete();
            return;
        }
        if (!part.renameTo(new File(getFilesDir(), "pair-ticket"))) {
            Log.e(TAG, "cannot move the pairing link");
        }
    }

    /** A MakerWorld link (bambustudio://open?file=...) for the Rust side: files/<name>, written whole. */
    private void writeWhole(String name, String text) {
        File part = new File(getFilesDir(), "." + name);
        try (OutputStream out = new FileOutputStream(part)) {
            out.write(text.getBytes(java.nio.charset.StandardCharsets.UTF_8));
        } catch (Exception e) {
            Log.e(TAG, "cannot keep the link", e);
            part.delete();
            return;
        }
        if (!part.renameTo(new File(getFilesDir(), name))) {
            Log.e(TAG, "cannot move the link");
        }
    }

    /** Called from Rust: the clipboard's text ("Pegar" on the pairing card), or "" when it has none. */
    public String clipboardText() {
        try {
            ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            ClipData clip = cm == null ? null : cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return "";
            }
            CharSequence text = clip.getItemAt(0).coerceToText(this);
            return text == null ? "" : text.toString();
        } catch (Exception e) {
            Log.w(TAG, "no clipboard", e);
            return "";
        }
    }

    /** Called from Rust: the system picker, for models (STL, OBJ, 3MF) and presets to import (.json, .bbscfg, .bbsflmt, .zip). */
    public void pickModels() {
        runOnUiThread(() -> {
            Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            pick.addCategory(Intent.CATEGORY_OPENABLE);
            pick.setType("*/*");
            pick.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            try {
                startActivityForResult(pick, PICK);
            } catch (Exception e) {
                Log.e(TAG, "no file picker", e);
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK || result != RESULT_OK || data == null) {
            return;
        }
        ClipData clip = data.getClipData();
        java.util.ArrayList<Uri> uris = new java.util.ArrayList<>();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) {
                uris.add(clip.getItemAt(i).getUri());
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        copyToInbox(uris);
    }

    /** The name the other app gives the file, made safe as a file name. */
    private String displayName(Uri uri) {
        String name = null;
        if (ContentResolver.SCHEME_CONTENT.equals(uri.getScheme())) {
            try (Cursor c = getContentResolver().query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
                if (c != null && c.moveToFirst() && !c.isNull(0)) {
                    name = c.getString(0);
                }
            } catch (Exception e) {
                Log.w(TAG, "no display name for " + uri, e);
            }
        }
        if (name == null) {
            name = uri.getLastPathSegment();
        }
        if (name == null || name.isEmpty()) {
            name = "modelo";
        }
        name = name.replaceAll("[/\\\\:*?\"<>|]", "_");
        String lower = name.toLowerCase(java.util.Locale.ROOT);
        boolean preset = lower.endsWith(".json") || lower.endsWith(".bbscfg") || lower.endsWith(".bbsflmt")
            || lower.endsWith(".zip");
        if (!preset && !lower.endsWith(".stl") && !lower.endsWith(".obj") && !lower.endsWith(".3mf")
            && !lower.endsWith(".bread")) {
            String type = getContentResolver().getType(uri);
            if (type != null && type.contains("json")) {
                name += ".json";
            } else if (type != null && type.contains("zip")) {
                name += ".zip";
            } else if (type != null && type.contains("3mf") || type != null && type.contains("3dmanufacturing")) {
                name += ".3mf";
            } else if (type != null && type.contains("obj")) {
                name += ".obj";
            } else {
                name += ".stl";
            }
        }
        return name;
    }

    /** Numbers the picks of this process (each has its own inbox mark). */
    private static final java.util.concurrent.atomic.AtomicInteger PICKS = new java.util.concurrent.atomic.AtomicInteger();

    /**
     * Copies what was picked or shared at once into files/inbox, off the UI
     * thread, one file after another. A mark of its own,
     * files/inbox/.batch-(pid)-(n), is there from before the first copy
     * until after the last, touched after each file, so the Rust side, which
     * polls the inbox, opens them all as one batch (never the first files
     * alone, then the rest in place of them), and two picks in a row never
     * share one. A mark of another process is one a crash left.
     */
    private void copyToInbox(final java.util.List<Uri> uris) {
        if (uris.isEmpty()) {
            return;
        }
        final File inbox = new File(getFilesDir(), "inbox");
        inbox.mkdirs();
        final File batch = new File(inbox, ".batch-" + android.os.Process.myPid() + "-" + PICKS.incrementAndGet());
        try {
            new FileOutputStream(batch).close();
        } catch (Exception e) {
            Log.e(TAG, "cannot mark the batch", e);
        }
        final java.util.ArrayList<Uri> all = new java.util.ArrayList<>(uris);
        new Thread(() -> {
            for (Uri uri : all) {
                String name = displayName(uri);
                File part = new File(inbox, "." + name);
                try (InputStream in = getContentResolver().openInputStream(uri);
                     OutputStream out = new FileOutputStream(part)) {
                    copy(in, out);
                } catch (Exception e) {
                    Log.e(TAG, "cannot copy " + uri, e);
                    part.delete();
                    continue;
                }
                if (!part.renameTo(new File(inbox, name))) {
                    Log.e(TAG, "cannot move " + part);
                }
                // Still under way: a long pick never looks stale.
                batch.setLastModified(System.currentTimeMillis());
            }
            batch.delete();
        }, "nudl-inbox").start();
    }

    private static void copy(InputStream in, OutputStream out) throws java.io.IOException {
        byte[] buf = new byte[1 << 16];
        int n;
        while ((n = in.read(buf)) > 0) {
            out.write(buf, 0, n);
        }
    }

    /**
     * Called from Rust: saves a file into Downloads/nudl. Returns where it
     * went, or "!" and why it failed.
     */
    public String saveToDownloads(String path) {
        File file = new File(path);
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, file.getName());
        values.put(MediaStore.MediaColumns.MIME_TYPE, "application/octet-stream");
        values.put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/nudl");
        ContentResolver resolver = getContentResolver();
        Uri uri;
        try {
            uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
        } catch (Exception e) {
            return "!" + e.getMessage();
        }
        if (uri == null) {
            return "!could not create the file in Downloads";
        }
        try (InputStream in = new FileInputStream(file);
             OutputStream out = resolver.openOutputStream(uri)) {
            copy(in, out);
        } catch (Exception e) {
            resolver.delete(uri, null, null);
            return "!" + e.getMessage();
        }
        String saved = file.getName();
        try (Cursor c = resolver.query(uri, new String[] {MediaStore.MediaColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                saved = c.getString(0);
            }
        } catch (Exception ignored) {
            // The name asked for is fine to show.
        }
        return "Downloads/nudl/" + saved;
    }

    /** Called from Rust: the share sheet for a file in files/share. */
    public void share(String path) {
        final File file = new File(path);
        runOnUiThread(() -> {
            Uri uri = SharedFiles.uriFor(file.getName());
            Intent send = new Intent(Intent.ACTION_SEND);
            send.setType("application/octet-stream");
            send.putExtra(Intent.EXTRA_STREAM, uri);
            send.putExtra(Intent.EXTRA_TITLE, file.getName());
            send.setClipData(ClipData.newRawUri(file.getName(), uri));
            send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            try {
                startActivity(Intent.createChooser(send, file.getName()));
            } catch (Exception e) {
                Log.e(TAG, "cannot share", e);
            }
        });
    }

    /** Called from Rust: whether nudl may install apps ("install unknown apps"). */
    public boolean canInstallPackages() {
        return getPackageManager().canRequestPackageInstalls();
    }

    /** Called from Rust: Android's "install unknown apps" setting, for nudl. */
    public void openInstallSettings() {
        runOnUiThread(() -> {
            Intent open = new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + getPackageName()));
            try {
                startActivity(open);
            } catch (Exception e) {
                Log.e(TAG, "no install setting", e);
            }
        });
    }

    /**
     * Called from Rust: the system installer for a downloaded update in
     * files/updates (already checked against its SHA-256). Returns "" or
     * "!" and why it failed.
     */
    public String installApk(String path) {
        final Uri uri;
        try {
            uri = UpdateFiles.uriFor(this, new File(path));
        } catch (Exception e) {
            return "!" + e.getMessage();
        }
        runOnUiThread(() -> {
            Intent install = new Intent(Intent.ACTION_VIEW);
            install.setDataAndType(uri, UpdateFiles.APK);
            install.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
            try {
                startActivity(install);
            } catch (Exception e) {
                Log.e(TAG, "no package installer", e);
            }
        });
        return "";
    }
}
