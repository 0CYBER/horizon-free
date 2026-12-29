package dev.horizonlab.parity;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.SharedConstants;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.chunk.storage.IOWorker;
import net.minecraft.world.level.chunk.storage.RegionStorageInfo;

/** Which chunks of a region's first row vanilla's IOWorker calls old. */
public final class VanillaOldChunkOracle {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var open = IOWorker.class.getDeclaredConstructor(RegionStorageInfo.class, Path.class, boolean.class);
        open.setAccessible(true);
        var rows = new ArrayList<String>();
        var info = new RegionStorageInfo("parity", Level.OVERWORLD, "chunk");
        try (var worker = open.newInstance(info, Path.of(args[0], "region"), false)) {
            for (int x = 0; x < 32; x++) {
                rows.add(x + " " + worker.isOldChunkAround(new ChunkPos(x, 0), 0));
            }
        }
        Files.write(Path.of(args[1]), rows);
    }
}
