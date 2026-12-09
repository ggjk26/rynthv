package org.rynthv.mobile;

import android.content.res.AssetManager;
import java.io.*;
import java.nio.file.*;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashSet;
import java.util.Set;
import java.util.stream.Stream;

final class StarterContent {
    private static final String[] REQUIRED = {"voice.nofs", "license.txt", "package-config"};
    private static final String[] OPTIONAL = {"profile.png", "background.png", "example.svp"};
    private static final String BANK = "Luo-Tianyi-Bundled";

    static boolean installed(File files) {
        Path bank = files.toPath().resolve("starter-v1").resolve(BANK);
        for (String name : REQUIRED) {
            Path path = bank.resolve(name);
            try {
                if (!Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS) || Files.size(path) == 0) return false;
            } catch (IOException e) { return false; }
        }
        return true;
    }

    // Publish the complete bank together before the native catalog starts.
    // Artwork and the demo score are independent, optional local resources.
    static synchronized void install(AssetManager assets, File files) throws IOException {
        String[] names = assets.list("starter");
        if (names == null || names.length == 0 || installed(files)) return;
        Set<String> present = new HashSet<>(Arrays.asList(names));
        for (String name : REQUIRED) {
            if (!present.contains(name)) throw new IOException("缺少 starter/" + name);
        }
        Path target = files.toPath().resolve("starter-v1");
        if (Files.exists(target, LinkOption.NOFOLLOW_LINKS)) {
            throw new IOException("旧内置资源目录不完整；请保留工程备份后检查该目录");
        }
        Path stage = Files.createTempDirectory(files.toPath(), "starter-v1.installing-");
        try {
            Path bank = Files.createDirectory(stage.resolve(BANK));
            for (String name : REQUIRED) copy(assets, name, bank.resolve(name));
            for (String name : OPTIONAL) {
                if (present.contains(name)) {
                    copy(assets, name, name.equals("example.svp") ? stage.resolve(name) : bank.resolve(name));
                }
            }
            Files.move(stage, target, StandardCopyOption.ATOMIC_MOVE);
        } finally {
            if (Files.exists(stage)) {
                try (Stream<Path> paths = Files.walk(stage)) {
                    Path[] cleanup = paths.sorted(Comparator.reverseOrder()).toArray(Path[]::new);
                    for (Path path : cleanup) Files.deleteIfExists(path);
                }
            }
        }
    }

    private static void copy(AssetManager assets, String name, Path destination) throws IOException {
        try (InputStream in = assets.open("starter/" + name)) {
            Files.copy(in, destination);
        }
        if (Files.size(destination) == 0) throw new IOException("空内置资源：" + name);
    }
}
