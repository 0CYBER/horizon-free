package dev.horizonlab.parity;

import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.concurrent.atomic.AtomicReferenceArray;
import net.minecraft.SharedConstants;
import net.minecraft.client.multiplayer.ClientChunkCache;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.chunk.ChunkAccess;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.LevelChunkSection;

/**
 * Replays ops.txt through vanilla 26.3's ClientChunkCache: its own updateViewCenter,
 * updateViewRadius, drop and Storage.replace. Only the packet parsing of a load is left out.
 * Compares which columns stay resident; per-column cleanup on unload is not compared.
 */
public final class VanillaClientChunkStorageOracle {
    /** Never constructed: allocated bare, so unload's lighting and entity teardown is skipped. */
    private static final class QuietLevel extends ClientLevel {
        private QuietLevel() {
            super(null, null, null, null, 0, 0, null, false, 0L, 0);
        }

        @Override
        public void unload(LevelChunk chunk) {}
    }

    private static Field field(Class<?> type, String name) throws Exception {
        Field f = type.getDeclaredField(name);
        f.setAccessible(true);
        return f;
    }

    private static Method method(Class<?> type, String name, Class<?>... params) throws Exception {
        Method m = type.getDeclaredMethod(name, params);
        m.setAccessible(true);
        return m;
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        var unsafeClass = Class.forName("sun.misc.Unsafe");
        var unsafe = field(unsafeClass, "theUnsafe").get(null);
        var allocate = unsafeClass.getMethod("allocateInstance", Class.class);

        Class<?> storageClass = Class.forName("net.minecraft.client.multiplayer.ClientChunkCache$Storage");
        Constructor<?> storageCtor = storageClass.getDeclaredConstructor(ClientChunkCache.class, int.class);
        storageCtor.setAccessible(true);

        Method calcStorageRange = method(ClientChunkCache.class, "calculateStorageRange", int.class);
        Method getIndex = method(storageClass, "getIndex", int.class, int.class);
        Method inRange = method(storageClass, "inRange", int.class, int.class);

        Field chunksField = field(storageClass, "chunks");
        Field chunkPosField = field(ChunkAccess.class, "chunkPos");
        Field sectionsField = field(ChunkAccess.class, "sections");

        ClientChunkCache cache = (ClientChunkCache) allocate.invoke(unsafe, ClientChunkCache.class);
        field(ClientChunkCache.class, "level").set(cache, allocate.invoke(unsafe, QuietLevel.class));
        Field storageField = field(ClientChunkCache.class, "storage");
        storageField.set(cache, storageCtor.newInstance(cache, (int) calcStorageRange.invoke(null, 12)));
        Method replace = method(storageClass, "replace", int.class, LevelChunk.class);

        Path dir = Path.of(args[0]);
        List<String> ops = Files.readAllLines(dir.resolve("ops.txt"));
        List<String> out = new ArrayList<>(ops.size());

        for (String line : ops) {
            if (line.isBlank()) {
                continue;
            }
            String[] parts = line.split("\\s+");
            int x = Integer.parseInt(parts[1]);
            int z = parts.length > 2 ? Integer.parseInt(parts[2]) : 0;
            switch (parts[0]) {
                case "radius" -> cache.updateViewRadius(x);
                case "center" -> cache.updateViewCenter(x, z);
                case "forget" -> cache.drop(new ChunkPos(x, z));
                case "load" -> {
                    // replaceWithPacketData without the packet: its range test, slot and replace.
                    Object storage = storageField.get(cache);
                    if ((boolean) inRange.invoke(storage, x, z)) {
                        LevelChunk chunk = (LevelChunk) allocate.invoke(unsafe, LevelChunk.class);
                        chunkPosField.set(chunk, new ChunkPos(x, z));
                        sectionsField.set(chunk, new LevelChunkSection[0]);
                        replace.invoke(storage, getIndex.invoke(storage, x, z), chunk);
                    }
                }
                default -> throw new IllegalArgumentException("Unknown op: " + line);
            }

            Object storage = storageField.get(cache);
            @SuppressWarnings("unchecked")
            AtomicReferenceArray<LevelChunk> chunks =
                (AtomicReferenceArray<LevelChunk>) chunksField.get(storage);
            List<ChunkPos> resident = new ArrayList<>();
            for (int i = 0; i < chunks.length(); i++) {
                LevelChunk chunk = chunks.get(i);
                if (chunk != null) {
                    resident.add(chunk.getPos());
                }
            }
            resident.sort(Comparator.comparingInt(ChunkPos::x).thenComparingInt(ChunkPos::z));
            if (resident.isEmpty()) {
                out.add("-");
            } else {
                StringBuilder sb = new StringBuilder();
                for (int i = 0; i < resident.size(); i++) {
                    if (i > 0) {
                        sb.append(' ');
                    }
                    ChunkPos pos = resident.get(i);
                    sb.append(pos.x()).append(',').append(pos.z());
                }
                out.add(sb.toString());
            }
        }

        Files.write(dir.resolve("vanilla.txt"), out);
    }
}
