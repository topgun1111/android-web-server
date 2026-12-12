package dev.localweb.server;

import android.content.Context;
import android.os.Build;
import android.system.Os;
import java.io.*;
import java.util.concurrent.TimeUnit;

/** Offline compatibility check: never establishes an internet tunnel. */
final class TunnelCheck {
    static String run(Context context) throws Exception {
        if (!WebService.ready) throw new IOException("Önce sunucuyu başlatın.");
        File root = RuntimeFiles.runtime(context);
        File binary = new File(root, "cloudflared");
        File stage = new File(root, "cloudflared.pending");
        try (InputStream input = context.getAssets().open("cloudflared-" + Build.SUPPORTED_64_BIT_ABIS[0] + ".bin");
             OutputStream output = new FileOutputStream(stage)) {
            RuntimeFiles.copy(input, output);
        }
        Os.chmod(stage.getPath(), 0700);
        java.nio.file.Files.move(stage.toPath(), binary.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING,
                java.nio.file.StandardCopyOption.ATOMIC_MOVE);
        String libs = context.getApplicationInfo().nativeLibraryDir;
        File output = File.createTempFile("cloudflared-check-", ".log", context.getCacheDir());
        Process process = null;
        try {
            ProcessBuilder builder = new ProcessBuilder(libs + "/libproot.so", "-0", "--kill-on-exit",
                    "-r", root.getPath(), "-w", "/", "-b", "/dev", "-b", "/proc",
                    "/cloudflared", "--version").redirectErrorStream(true).redirectOutput(output);
            builder.environment().put("PROOT_LOADER", libs + "/libproot-loader.so");
            builder.environment().put("PROOT_TMP_DIR", context.getCacheDir().getPath());
            builder.environment().put("PROOT_NO_SECCOMP", "1");
            process = builder.start();
            if (!process.waitFor(15, TimeUnit.SECONDS)) throw new IOException("Tünel istemcisi zaman aşımı");
            String result = new String(java.nio.file.Files.readAllBytes(output.toPath()), java.nio.charset.StandardCharsets.UTF_8);
            if (process.exitValue() != 0 || !result.contains("cloudflared version 2026.12.0"))
                throw new IOException("Tünel istemcisi çalışmadı (kod " + process.exitValue() + ")");
            return "Tünel istemcisi hazır: cloudflared 2026.12.0";
        } finally {
            if (process != null && process.isAlive()) process.destroyForcibly();
            output.delete();
        }
    }
}
