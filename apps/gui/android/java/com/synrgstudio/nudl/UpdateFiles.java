// Serves files/updates/<version>/<name>.apk read-only to the system package
// installer (an update nudl downloaded and checked, `apps/gui/src/update.rs`).

package com.synrgstudio.nudl;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.List;

public class UpdateFiles extends ContentProvider {
    static final String AUTHORITY = "com.synrgstudio.nudl.updates";
    static final String APK = "application/vnd.android.package-archive";

    private static File root(Context context) {
        return new File(context.getFilesDir(), "updates");
    }

    /** The URI of an APK under files/updates/<version>/. */
    static Uri uriFor(Context context, File apk) throws IOException {
        File file = apk.getCanonicalFile();
        File dir = file.getParentFile();
        if (dir == null || !root(context).getCanonicalFile().equals(dir.getParentFile()) || !file.isFile()) {
            throw new FileNotFoundException("not an update: " + apk);
        }
        return new Uri.Builder().scheme("content").authority(AUTHORITY)
            .appendPath(dir.getName()).appendPath(file.getName()).build();
    }

    private File fileFor(Uri uri) throws FileNotFoundException {
        List<String> parts = uri.getPathSegments();
        if (parts.size() != 2) {
            throw new FileNotFoundException(String.valueOf(uri));
        }
        for (String part : parts) {
            if (part.isEmpty() || part.contains("/") || part.startsWith(".")) {
                throw new FileNotFoundException(String.valueOf(uri));
            }
        }
        if (!parts.get(1).endsWith(".apk")) {
            throw new FileNotFoundException(String.valueOf(uri));
        }
        File file = new File(new File(root(getContext()), parts.get(0)), parts.get(1));
        if (!file.isFile()) {
            throw new FileNotFoundException(String.valueOf(uri));
        }
        return file;
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(fileFor(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        File file;
        try {
            file = fileFor(uri);
        } catch (FileNotFoundException e) {
            return null;
        }
        String[] cols = projection != null ? projection : new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        MatrixCursor cursor = new MatrixCursor(cols, 1);
        Object[] row = new Object[cols.length];
        for (int i = 0; i < cols.length; i++) {
            if (OpenableColumns.DISPLAY_NAME.equals(cols[i])) {
                row[i] = file.getName();
            } else if (OpenableColumns.SIZE.equals(cols[i])) {
                row[i] = file.length();
            }
        }
        cursor.addRow(row);
        return cursor;
    }

    @Override
    public String getType(Uri uri) {
        return APK;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException("read-only");
    }

    @Override
    public int delete(Uri uri, String selection, String[] args) {
        throw new UnsupportedOperationException("read-only");
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] args) {
        throw new UnsupportedOperationException("read-only");
    }
}
