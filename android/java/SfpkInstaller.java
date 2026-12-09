package org.rynthv.mobile;

import java.io.*;
import java.nio.file.*;
import java.security.*;
import java.util.*;
import java.util.zip.*;

/** Local ZIP-format SFPK installation, without trusting document-provider paths. */
final class SfpkInstaller {
    private static final long MAX_ARCHIVE = 2L * 1024 * 1024 * 1024;
    private static final long MAX_ENTRY = 1024L * 1024 * 1024;
    private static final long MAX_TOTAL = 3L * 1024 * 1024 * 1024;
    private static final int MAX_ENTRIES = 4096;

    static final class Result {
        final Path directory;
        final boolean alreadyInstalled;
        Result(Path directory, boolean alreadyInstalled) {
            this.directory = directory;
            this.alreadyInstalled = alreadyInstalled;
        }
    }

    static synchronized Result install(InputStream input, Path files) throws IOException {
        Path flat = files.resolve("Workspace").resolve("Flat");
        Files.createDirectories(flat);
        // Stage outside the scanned workspace. Only a complete install is published.
        Path stage = Files.createTempDirectory(files, "sfpk-install-");
        try {
            Path archive = stage.resolve("source.sfpk");
            MessageDigest digest;
            try { digest = MessageDigest.getInstance("SHA-256"); }
            catch (NoSuchAlgorithmException e) { throw new IOException(e); }
            try (OutputStream out = Files.newOutputStream(archive, StandardOpenOption.CREATE_NEW);
                 DigestInputStream hashed = new DigestInputStream(new FilterInputStream(input) {
                     @Override public void close() {} // caller owns input
                 }, digest)) {
                copy(hashed, out, MAX_ARCHIVE);
            }
            StringBuilder id = new StringBuilder("sfpk-");
            for (byte value : digest.digest()) id.append(String.format(Locale.ROOT, "%02x", value & 255));
            Path target = flat.resolve(id.toString());
            if (Files.isDirectory(target)) return new Result(target, true);
            Path payload = Files.createDirectory(stage.resolve("payload"));
            extract(archive, payload);
            Files.move(payload, target, StandardCopyOption.ATOMIC_MOVE);
            return new Result(target, false);
        } finally {
            deleteTree(stage);
        }
    }

    private static String safeName(String name) throws IOException {
        if (name.isEmpty() || name.length() > 1024 || name.startsWith("/") ||
                name.contains("\\") || name.contains(":") || name.indexOf(0) >= 0) {
            throw new IOException("Invalid archive entry path");
        }
        String path = name.endsWith("/") ? name.substring(0, name.length() - 1) : name;
        String[] parts = path.split("/", -1);
        if (parts.length > 8) throw new IOException("Archive nesting limit exceeded");
        for (String part : parts)
            if (part.isEmpty() || part.equals(".") || part.equals(".."))
                throw new IOException("Unsafe archive entry path");
        return path;
    }

    private static boolean allowed(String name) {
        String[] parts = name.split("/");
        if (parts.length == 1) return Arrays.asList("config.json","voice.nofs","info.nofs",
            "profile.png","background.png","license.txt","package-config","readme.txt").contains(name)
            || name.endsWith(".dnni");
        if (parts[0].equals("models")) return name.endsWith(".dnni");
        if (parts[0].equals("phonesets")) return name.endsWith(".data") || name.endsWith(".txt");
        return false;
    }

    private static void extract(Path archive, Path payload) throws IOException {
        try (ZipFile zip = new ZipFile(archive.toFile())) {
            if (zip.size() == 0 || zip.size() > MAX_ENTRIES) throw new IOException("Invalid SFPK entry count");
            List<ZipEntry> entries = new ArrayList<>();
            Set<String> seen = new HashSet<>();
            String prefix = null;
            boolean rootBank = false;
            long declaredTotal = 0;
            Enumeration<? extends ZipEntry> all = zip.entries();
            while (all.hasMoreElements()) {
                ZipEntry entry = all.nextElement();
                String name = safeName(entry.getName());
                if (!seen.add(name.toLowerCase(Locale.ROOT))) throw new IOException("Duplicate archive entry");
                if (entry.isDirectory()) continue;
                if (entry.getSize() < 0 || entry.getSize() > MAX_ENTRY ||
                    entry.getSize() > MAX_TOTAL - declaredTotal) throw new IOException("SFPK unpacked size limit exceeded");
                declaredTotal += entry.getSize();
                entries.add(entry);
                String lower = name.toLowerCase(Locale.ROOT);
                if (lower.equals("voice.nofs") || lower.equals("info.nofs")) rootBank = true;
                else if (lower.endsWith("/voice.nofs") || lower.endsWith("/info.nofs")) {
                    String candidate = name.substring(0, name.lastIndexOf('/') + 1);
                    if (prefix != null && !prefix.equals(candidate)) throw new IOException("Multiple SFPK bank roots");
                    prefix = candidate;
                }
            }
            if (rootBank && prefix != null) throw new IOException("Multiple SFPK bank roots");
            if (!rootBank && prefix == null) throw new IOException("SFPK has no voice.nofs or info.nofs");
            String root = rootBank ? "" : prefix;
            long total = 0;
            boolean bank = false;
            for (ZipEntry entry : entries) {
                String path = safeName(entry.getName());
                if (!path.startsWith(root)) continue;
                String relative = path.substring(root.length()).toLowerCase(Locale.ROOT);
                if (!allowed(relative)) continue; // never install arbitrary executables or projects
                Path destination = payload.resolve(relative).normalize();
                if (!destination.startsWith(payload)) throw new IOException("Archive escapes install directory");
                Files.createDirectories(destination.getParent());
                CRC32 crc = new CRC32();
                long bytes;
                try (InputStream stream = zip.getInputStream(entry);
                     CheckedInputStream checked = new CheckedInputStream(stream, crc);
                     OutputStream out = Files.newOutputStream(destination, StandardOpenOption.CREATE_NEW)) {
                    bytes = copy(checked, out, Math.min(MAX_ENTRY, MAX_TOTAL - total));
                }
                if (bytes != entry.getSize() || crc.getValue() != entry.getCrc())
                    throw new IOException("SFPK entry size or CRC mismatch");
                total += bytes;
                if (relative.equals("voice.nofs") || relative.equals("info.nofs")) {
                    if (bytes == 0) throw new IOException("Empty NOFS resource");
                    bank = true;
                }
            }
            if (!bank) throw new IOException("No installable NOFS resource");
        } catch (ZipException e) { throw new IOException("Not a readable ZIP-format SFPK", e); }
    }

    private static long copy(InputStream in, OutputStream out, long limit) throws IOException {
        long total = 0;
        byte[] buffer = new byte[65536];
        int read;
        while ((read = in.read(buffer)) != -1) {
            if (read > limit - total) throw new IOException("SFPK size limit exceeded");
            out.write(buffer, 0, read);
            total += read;
        }
        return total;
    }

    private static void deleteTree(Path root) throws IOException {
        try (java.util.stream.Stream<Path> walk = Files.walk(root)) {
            for (Path path : (Iterable<Path>) walk.sorted(Comparator.reverseOrder())::iterator)
                Files.deleteIfExists(path);
        }
    }
}
