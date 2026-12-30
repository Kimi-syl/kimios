package com.kimios.libos;

import java.io.*;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.zip.GZIPInputStream;
import javax.net.ssl.HttpsURLConnection;

/**
 * Android command tools. The APK contains only small per-ABI lock files.
 * All downloads and extraction happen on one worker, never the GUI thread.
 * Only package bytes matching the bundled digest are parsed. No package
 * scripts, triggers, environment files or system configuration are executed.
 */
final class GuestTools {
    private static final String CDN = "https://dl-cdn.alpinelinux.org/alpine/";
    private static volatile int status;
    private static volatile boolean cancel;
    private static volatile HttpsURLConnection connection;

    static int status() { return status; }

    static synchronized int stop() {
        cancel = true;
        HttpsURLConnection active = connection;
        if (active != null) active.disconnect();
        return status;
    }

    static synchronized int start(File disk, InputStream list) throws IOException {
        if (status > 0 && status < 100) {
            list.close();
            return status;
        }
        cancel = false;
        status = 1;
        new Thread(new Runnable() {
            @Override public void run() {
                int result;
                try (InputStream input = list) {
                    install(disk, input);
                    result = 100;
                } catch (Exception e) {
                    result = e instanceof DownloadError ? 101 : 102;
                    if (!cancel) System.err.println("KimiOS command setup: " + e);
                }
                status = cancel ? 103 : result;
            }
        }, "kimi-guest-tools").start();
        return status;
    }

    private static final class DownloadError extends IOException {
        DownloadError(String message) { super(message); }
    }

    private static byte[] read(InputStream in, int length) throws IOException {
        byte[] data = new byte[length];
        for (int off = 0; off < length;) {
            if (cancel) throw new InterruptedIOException();
            int n = in.read(data, off, length - off);
            if (n < 0) throw new EOFException();
            off += n;
        }
        return data;
    }

    private static boolean matches(byte[] data, String digest) throws Exception {
        byte[] hash = MessageDigest.getInstance("SHA-256").digest(data);
        for (int i = 0; i < hash.length; ++i) {
            if ((hash[i] & 255) != Integer.parseInt(digest.substring(i * 2, i * 2 + 2), 16)) return false;
        }
        return true;
    }

    private static byte[] packageBytes(File disk, String[] pin) throws Exception {
        int size = Integer.parseInt(pin[1]);
        String path = pin[2];
        String name = path.substring(path.lastIndexOf('/') + 1);
        File cache = new File(disk, "tools-cache/" + name);
        if (cache.length() == size) {
            try (InputStream in = new FileInputStream(cache)) {
                byte[] bytes = read(in, size);
                if (matches(bytes, pin[0])) return bytes;
            }
        }
        if (cancel) throw new InterruptedIOException();
        HttpsURLConnection c = (HttpsURLConnection) new URL(CDN + path).openConnection();
        connection = c;
        c.setInstanceFollowRedirects(false);
        c.setConnectTimeout(12000);
        c.setReadTimeout(25000);
        c.setRequestProperty("Accept-Encoding", "identity");
        try (InputStream in = c.getInputStream()) {
            byte[] bytes = read(in, size);
            if (in.read() < 0 && matches(bytes, pin[0])) return bytes;
        } catch (IOException e) {
            throw new DownloadError(name + " " + e);
        } finally {
            connection = null;
            c.disconnect();
        }
        throw new DownloadError(name + " did not match the bundled package");
    }

    // The same installer can be exercised on a desktop JVM with an offline cache.
    static void install(File disk, InputStream list) throws Exception {
        Path root = disk.toPath().resolve("alpine/root").toAbsolutePath().normalize();
        mkdir(root.getParent());
        mkdir(root);
        mkdir(disk.toPath().resolve("home"));
        mkdir(disk.toPath().resolve("tmp"));
        ArrayList<String[]> pins = new ArrayList<>();
        BufferedReader reader = new BufferedReader(new InputStreamReader(list, StandardCharsets.UTF_8));
        for (String line; (line = reader.readLine()) != null;) pins.add(line.split(" "));
        if (pins.isEmpty()) throw new IOException("Empty package list");
        for (int i = 0; i < pins.size(); ++i) {
            if (cancel) throw new InterruptedIOException();
            status = 2 + i * 97 / pins.size();
            byte[] data = packageBytes(disk, pins.get(i));
            try (GZIPInputStream gz = new GZIPInputStream(new ByteArrayInputStream(data), 65536)) {
                extract(gz, root);
            }
        }
        // The static BusyBox matches the running ABI. Keep the original applet
        // links from Toolbox and provide core aliases for clean installs.
        for (String name : "sh ash ls cp mv rm cat mkdir pwd echo printf grep sed env tar vi".split(" ")) {
            Path path = root.resolve("bin/" + name);
            if (!Files.exists(path, LinkOption.NOFOLLOW_LINKS)) Files.createSymbolicLink(path, Paths.get("busybox"));
        }
        for (String bin : "bin/busybox bin/sh usr/bin/git usr/bin/node usr/bin/npm usr/bin/python3 usr/bin/pip3 usr/bin/curl usr/bin/rg etc/ssl/certs/ca-certificates.crt".split(" ")) {
            if (!Files.isRegularFile(root.resolve(bin))) throw new IOException("Missing " + bin);
        }
    }

    private static void mkdir(Path path) throws IOException {
        if (Files.isSymbolicLink(path)) throw new IOException("Unexpected directory link " + path);
        if (Files.isDirectory(path)) return;
        Files.createDirectory(path);
    }

    private static int octal(byte[] data, int at, int len) throws IOException {
        int n = 0;
        for (int i = at; i < at + len; ++i) {
            if (data[i] == 0 || data[i] == 32) continue;
            if (data[i] < '0' || data[i] > '7' || n > (128 << 17)) throw new IOException("Bad tar integer");
            n = n * 8 + data[i] - '0';
        }
        return n;
    }

    private static String field(byte[] data, int at, int len) {
        int end = at;
        while (end < at + len && data[end] != 0) ++end;
        return new String(data, at, end - at, StandardCharsets.UTF_8);
    }

    private static void skip(InputStream in, int size) throws IOException {
        while (size > 0) {
            long n = in.skip(size);
            if (n <= 0) throw new EOFException();
            size -= (int)n;
        }
    }

    /** .apk v2 is concatenated gzip members with tar records and pax paths. */
    private static void extract(InputStream in, Path root) throws IOException {
        String paxPath = null, paxLink = null;
        byte[] buf = new byte[65536];
        while (true) {
            int first = in.read();
            if (first < 0) break;
            byte[] header = new byte[512];
            header[0] = (byte) first;
            System.arraycopy(read(in, 511), 0, header, 1, 511);
            if (first == 0) continue;
            int size = octal(header, 124, 12), type = header[156];
            int padding = (-size) & 511;
            if (type == 'x') {
                String fields = new String(read(in, size), StandardCharsets.UTF_8);
                for (String row : fields.split("\n")) {
                    String pair = row.substring(row.indexOf(' ') + 1);
                    if (pair.startsWith("path=")) paxPath = pair.substring(5);
                    if (pair.startsWith("linkpath=")) paxLink = pair.substring(9);
                }
                skip(in, padding);
                continue;
            }
            String name = paxPath != null ? paxPath : field(header, 0, 100);
            String prefix = field(header, 345, 155);
            if (paxPath == null && !prefix.isEmpty()) name = prefix + "/" + name;
            String link = paxLink != null ? paxLink : field(header, 157, 100);
            paxPath = paxLink = null;
            if (name.startsWith(".") || name.isEmpty()) {
                skip(in, size + padding);
                continue;
            }
            if (name.equals("bin/busybox.static")) name = "bin/busybox";
            Path dest = root.resolve(name).normalize();
            if (!dest.startsWith(root) || dest.equals(root)) throw new IOException("Invalid package path");
            Path dir = root;
            for (Path part : root.relativize(dest.getParent())) {
                dir = dir.resolve(part);
                mkdir(dir);
            }
            if (type == '5') {
                mkdir(dest);
            } else if (type == '2') {
                Path target = link.startsWith("/") ? root.resolve(link.substring(1)) : dir.resolve(link);
                target = target.normalize();
                if (!target.startsWith(root)) throw new IOException("Invalid package link");
                Files.deleteIfExists(dest);
                Files.createSymbolicLink(dest, dir.relativize(target));
            } else if (type == '0' || type == 0) {
                Path temp = Files.createTempFile(dir, ".install-", ".tmp");
                try {
                    try (OutputStream out = Files.newOutputStream(temp)) {
                        while (size > 0) {
                            if (cancel) throw new InterruptedIOException();
                            int n = in.read(buf, 0, Math.min(size, buf.length));
                            if (n <= 0) throw new EOFException();
                            out.write(buf, 0, n);
                            size -= n;
                        }
                    }
                    if ((octal(header, 100, 8) & 0111) != 0 && !temp.toFile().setExecutable(true, true))
                        throw new IOException("Cannot set executable " + name);
                    Files.move(temp, dest, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
                } finally {
                    Files.deleteIfExists(temp);
                }
            }
            skip(in, size + padding);
        }
    }
}
