package org.rynthv.mobile;

import android.database.Cursor;
import android.database.MatrixCursor;
import android.os.CancellationSignal;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsProvider;
import android.provider.DocumentsContract.Document;
import android.provider.DocumentsContract.Root;
import android.webkit.MimeTypeMap;
import java.io.*;
import java.util.Locale;

/** Exposes only the user workspace through the system document picker. */
public final class WorkspaceProvider extends DocumentsProvider {
    private File root;
    private static final String[] ROOT_COLUMNS = {Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID,
        Root.COLUMN_TITLE, Root.COLUMN_FLAGS, Root.COLUMN_ICON};
    private static final String[] DOC_COLUMNS = {Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME,
        Document.COLUMN_MIME_TYPE, Document.COLUMN_FLAGS, Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED};

    @Override public boolean onCreate() {
        root = new File(getContext().getFilesDir(), "Workspace");
        for (String dir : new String[]{"Projects", "SV1", "SV2", "Flat", "Models", "Contexts"}) {
            File f = new File(root, dir);
            if (!f.mkdirs() && !f.isDirectory()) return false;
        }
        return true;
    }
    private String id(File f) { return "work:" + root.toPath().relativize(f.toPath()).toString(); }
    private File resolve(String id) throws FileNotFoundException {
        if (!id.startsWith("work:")) throw new FileNotFoundException();
        try {
            File f = new File(root, id.substring(5)).getCanonicalFile();
            if (f.toPath().startsWith(root.getCanonicalFile().toPath()) && f.exists()) return f;
        } catch (IOException ignored) { }
        throw new FileNotFoundException(id);
    }
    @Override public Cursor queryRoots(String[] projection) {
        MatrixCursor c = new MatrixCursor(projection == null ? ROOT_COLUMNS : projection);
        c.newRow().add(Root.COLUMN_ROOT_ID, "work").add(Root.COLUMN_DOCUMENT_ID, id(root))
            .add(Root.COLUMN_TITLE, getContext().getApplicationInfo().loadLabel(getContext().getPackageManager())).add(Root.COLUMN_FLAGS, Root.FLAG_LOCAL_ONLY | Root.FLAG_SUPPORTS_IS_CHILD)
            .add(Root.COLUMN_ICON, android.R.drawable.ic_menu_edit);
        return c;
    }
    @Override public boolean isChildDocument(String parent, String child) {
        try { File p=resolve(parent), f=resolve(child); return !f.equals(p) && f.toPath().startsWith(p.toPath()); }
        catch (FileNotFoundException e) { return false; }
    }
    private void row(MatrixCursor c, File f) {
        boolean dir = f.isDirectory();
        String ext = MimeTypeMap.getFileExtensionFromUrl(f.getName()).toLowerCase(Locale.ROOT);
        String mime = dir ? Document.MIME_TYPE_DIR : MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        int flags = dir ? Document.FLAG_DIR_SUPPORTS_CREATE : Document.FLAG_SUPPORTS_WRITE;
        if (!f.equals(root) && !root.equals(f.getParentFile())) flags |= Document.FLAG_SUPPORTS_DELETE;
        c.newRow().add(Document.COLUMN_DOCUMENT_ID,id(f)).add(Document.COLUMN_DISPLAY_NAME,f.equals(root) ? "RynthV" : f.getName())
            .add(Document.COLUMN_MIME_TYPE,mime == null ? "application/octet-stream" : mime)
            .add(Document.COLUMN_FLAGS,flags).add(Document.COLUMN_SIZE, dir ? null : f.length())
            .add(Document.COLUMN_LAST_MODIFIED,f.lastModified());
    }
    @Override public Cursor queryDocument(String id, String[] projection) throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection == null ? DOC_COLUMNS : projection);
        row(c, resolve(id));
        return c;
    }
    @Override public Cursor queryChildDocuments(String id, String[] projection, String sort) throws FileNotFoundException {
        MatrixCursor c = new MatrixCursor(projection == null ? DOC_COLUMNS : projection);
        File[] children = resolve(id).listFiles();
        if (children == null) throw new FileNotFoundException(id);
        for (File f : children) row(c, f);
        return c;
    }
    @Override public ParcelFileDescriptor openDocument(String id, String mode, CancellationSignal signal) throws FileNotFoundException {
        return ParcelFileDescriptor.open(resolve(id), ParcelFileDescriptor.parseMode(mode));
    }
    @Override public String createDocument(String parent, String mime, String name) throws FileNotFoundException {
        if (name.isEmpty() || name.equals(".") || name.equals("..") || name.contains("/")) throw new FileNotFoundException(name);
        File f = new File(resolve(parent), name);
        try {
            if (Document.MIME_TYPE_DIR.equals(mime) ? f.mkdir() : f.createNewFile()) return id(f);
        } catch (IOException ignored) { }
        throw new FileNotFoundException(name);
    }
    @Override public void deleteDocument(String id) throws FileNotFoundException {
        File f = resolve(id);
        if (f.equals(root) || root.equals(f.getParentFile()) || !f.delete()) throw new FileNotFoundException(id);
    }
}
