package org.rynthv.mobile;

import android.content.res.AssetManager;
import java.io.*;
import java.nio.file.*;
import java.util.Arrays;

final class StarterContent {
    // Publish the entire resource set together before the native catalog starts.
    static synchronized void install(AssetManager assets, File files) throws IOException {
        String[] names = assets.list("starter");
        if (names == null || names.length == 0) return;
        Path target = files.toPath().resolve("starter-v1");
        if (Files.isDirectory(target)) return;
        Path stage = files.toPath().resolve("starter-v1.installing");
        Path bank = stage.resolve("Luo-Tianyi-Bundled");
        Files.createDirectories(bank);
        for (String name : Arrays.asList("voice.nofs", "profile.png", "background.png", "license.txt", "package-config", "example.svp")) {
            Path destination = name.equals("example.svp") ? stage.resolve(name) : bank.resolve(name);
            try (InputStream in = assets.open("starter/" + name)) {
                Files.copy(in, destination, StandardCopyOption.REPLACE_EXISTING);
            }
        }
        Files.move(stage, target, StandardCopyOption.ATOMIC_MOVE);
    }
}
