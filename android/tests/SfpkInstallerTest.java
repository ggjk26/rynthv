package org.rynthv.mobile;

import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.*;

public final class SfpkInstallerTest {
    static byte[] archive(String... names) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (ZipOutputStream zip = new ZipOutputStream(out)) {
            for (String name : names) {
                zip.putNextEntry(new ZipEntry(name));
                zip.write(new byte[]{1,2,3});
                zip.closeEntry();
            }
        }
        return out.toByteArray();
    }
    static void check(boolean value) { if (!value) throw new AssertionError(); }
    static void reject(Path root, byte[] data) throws IOException {
        try { SfpkInstaller.install(new ByteArrayInputStream(data), root); }
        catch (IOException expected) { return; }
        throw new AssertionError("Invalid archive accepted");
    }
    public static void main(String[] args) throws IOException {
        Path root = Files.createTempDirectory("sfpk-test");
        try {
            byte[] bank = archive("voice.nofs", "config.json", "models/abc.dnni",
                "phonesets/japanese.txt", "profile.png", "payload.exe", "example.svp");
            SfpkInstaller.Result first = SfpkInstaller.install(new ByteArrayInputStream(bank), root);
            check(!first.alreadyInstalled && Files.isRegularFile(first.directory.resolve("models/abc.dnni")));
            check(Files.isRegularFile(first.directory.resolve("phonesets/japanese.txt")));
            check(!Files.exists(first.directory.resolve("payload.exe")) && !Files.exists(first.directory.resolve("example.svp")));
            SfpkInstaller.Result again = SfpkInstaller.install(new ByteArrayInputStream(bank), root);
            check(again.alreadyInstalled && first.directory.equals(again.directory));
            SfpkInstaller.Result wrapped = SfpkInstaller.install(new ByteArrayInputStream(archive("Bank/info.nofs", "Bank/config.json")), root);
            check(Files.exists(wrapped.directory.resolve("info.nofs")));
            reject(root, archive("voice.nofs", "../escape.dnni"));
            reject(root, archive("voice.nofs", "VOICE.NOFS"));
            reject(root, archive("config.json"));
            reject(root, archive("voice.nofs", "Other/voice.nofs"));
            reject(root, new byte[]{1,2,3});
            try (java.util.stream.Stream<Path> files = Files.list(root.resolve("Workspace/Flat"))) {
                check(files.count() == 2);
            }
            try (java.util.stream.Stream<Path> files = Files.list(root)) {
                check(files.noneMatch(p -> p.getFileName().toString().startsWith("sfpk-install-")));
            }
            System.out.println("SFPK importer regression tests passed");
        } finally {
            try (java.util.stream.Stream<Path> files = Files.walk(root)) {
                for (Path p : (Iterable<Path>) files.sorted(Comparator.reverseOrder())::iterator) Files.delete(p);
            }
        }
    }
}
