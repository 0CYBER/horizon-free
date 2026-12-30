package dev.horizonlab.parity;

import com.mojang.brigadier.StringReader;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.advancements.predicates.NbtPredicate;
import net.minecraft.commands.arguments.NbtPathArgument;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtUtils;
import net.minecraft.nbt.TagParser;
import net.minecraft.resources.Identifier;
import net.minecraft.util.ProblemReporter;
import net.minecraft.util.Util;
import net.minecraft.util.datafix.DataFixers;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntitySpawnRequest;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.level.storage.CommandStorage;
import net.minecraft.world.level.storage.SavedDataStorage;
import net.minecraft.world.level.storage.TagValueOutput;

/** Copy complete entities into real command storage, close it and read it back. */
public final class VanillaEntityNbtOrderOracle {
    private static Identifier id(int index) {
        return Identifier.parse("nbt_order:record_" + index);
    }

    public static void main(String[] args) throws Exception {
        var level = VanillaEntityComponentsOracle.createLevel();
        var cases = Files.readAllLines(Path.of(args[0]));
        Path entities = Path.of(args[1]), data = Path.of(args[2], "data");
        var path = NbtPathArgument.nbtPath().parse(new StringReader("whole"));
        var request = new EntitySpawnRequest(EntitySpawnReason.LOAD, false);
        try (var out = Files.newBufferedWriter(Path.of(args[3]))) {
            try (var files = new SavedDataStorage(data, DataFixers.getDataFixer(), level.registryAccess())) {
                var storage = new CommandStorage(files);
                for (int i = 0; i < cases.size(); i++) {
                    var source = TagParser.parseCompoundFully(cases.get(i));
                    var entity = EntityType.loadEntityRecursive(source, level, request, e -> e);
                    var saved = TagValueOutput.createWithContext(ProblemReporter.DISCARDING, level.registryAccess());
                    if (entity == null || !entity.saveAsPassenger(saved)) throw new AssertionError(cases.get(i));
                    NbtIo.write(saved.buildResult(), entities.resolve(i + ".nbt"));

                    var live = NbtPredicate.getEntityTagToCompare(entity);
                    out.write(NbtUtils.toPrettyComponent(live).getString() + "\n");
                    var target = storage.get(id(i));
                    if (path.set(target, live) != 1) throw new AssertionError("copy failed");
                    storage.set(id(i), target);
                    out.write(NbtUtils.toPrettyComponent(storage.get(id(i))).getString() + "\n");
                }
            }
            try (var files = new SavedDataStorage(data, DataFixers.getDataFixer(), level.registryAccess())) {
                var reloaded = new CommandStorage(files);
                for (int i = 0; i < cases.size(); i++) {
                    var record = reloaded.get(id(i));
                    if (!record.contains("whole")) throw new AssertionError("missing " + id(i));
                    out.write(NbtUtils.toPrettyComponent(record).getString() + "\n");
                }
            }
        } finally {
            Util.shutdownExecutors();
        }
    }
}
