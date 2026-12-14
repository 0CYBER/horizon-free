package dev.horizonlab.parity;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.SharedConstants;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtIo;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.storage.LevelStorageSource;

/** Exercise the pinned game's world list without opening a world. */
public final class VanillaMcRegionOracle {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        Path saves = Files.createDirectory(Path.of("saves"));
        for (int version : new int[] {19132, 19133}) {
            String folder = Integer.toString(version);
            CompoundTag data = new CompoundTag();
            data.putString("LevelName", folder);
            data.putInt("version", version);
            data.putInt("DataVersion", SharedConstants.getCurrentVersion().dataVersion().version());
            CompoundTag root = new CompoundTag();
            root.put("Data", data);
            NbtIo.writeCompressed(root, Files.createDirectory(saves.resolve(folder)).resolve("level.dat"));
        }

        var storage = LevelStorageSource.createDefault(saves);
        var rows = new ArrayList<String>();
        for (var level : storage.loadLevelSummaries(storage.findLevelCandidates()).join()) {
            rows.add("storage-actions %s %b %b %b %b".formatted(level.getLevelId(),
                    level.primaryActionActive(), level.canEdit(), level.canRecreate(), level.canDelete()));
            rows.add("storage-upload %s %b".formatted(level.getLevelId(), level.canUpload()));
        }
        Files.write(Path.of(args[0]), rows);
    }
}
