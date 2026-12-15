package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import com.mojang.serialization.Lifecycle;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import net.minecraft.core.MappedRegistry;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.level.dimension.LevelStem;
import net.minecraft.world.level.levelgen.WorldDimensions;

/**
 * The two lifecycle inputs of CreateWorldScreen.onCreate, from the pinned game: the baked dimensions'
 * lifecycle (WorldDimensions.bake over the selected dimensions, no data-pack stems) and
 * FeatureFlags.isExperimental over the enabled flags.
 */
public final class VanillaWorldCreationLifecycleOracle {
    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var ops = VanillaRegistries.createWorldLookup().createSerializationContext(JsonOps.INSTANCE);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1]), StandardCharsets.UTF_8))) {
            for (String line : Files.readAllLines(Path.of(args[0]))) {
                String[] fields = line.split("\t", 3);
                out.println("== " + fields[1]);
                boolean experimental;
                if (fields[0].equals("dims")) {
                    var stems = new LinkedHashMap<ResourceKey<LevelStem>, LevelStem>();
                    for (var entry : JsonParser.parseString(fields[2]).getAsJsonObject().entrySet()) {
                        stems.put(ResourceKey.create(Registries.LEVEL_STEM, Identifier.parse(entry.getKey())),
                            LevelStem.CODEC.parse(ops, entry.getValue()).getOrThrow());
                    }
                    var none = new MappedRegistry<LevelStem>(Registries.LEVEL_STEM, Lifecycle.stable()).freeze();
                    experimental = new WorldDimensions(stems).bake(none).lifecycle() != Lifecycle.stable();
                } else {
                    var names = new ArrayList<Identifier>();
                    for (String name : fields[2].split(",")) if (!name.isEmpty()) names.add(Identifier.parse(name));
                    experimental = FeatureFlags.isExperimental(FeatureFlags.REGISTRY.fromNames(names, unknown -> {}));
                }
                out.println("experimental " + experimental);
            }
        }
    }
}
