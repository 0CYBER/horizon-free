package dev.horizonlab.parity;

import com.google.gson.JsonArray;
import com.google.gson.JsonParser;
import java.lang.reflect.Method;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.TagParser;
import net.minecraft.resources.Identifier;
import net.minecraft.util.ProblemReporter;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntitySpawnRequest;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.level.storage.TagValueInput;

/**
 * Original oracle: whether an entity loaded with a `Glowing` value has shared flag 6, the bit its
 * clients are sent. Each case is an entity type and the compound it loads with Entity.load on a
 * stand-in ServerLevel.
 */
public final class VanillaEntityGlowingTagOracle {
    public static void main(String[] args) throws Exception {
        ParityData.init();
        VanillaVehicleContainerOracle.reflect();
        var level = VanillaVehicleContainerOracle.level();
        Method flag = Entity.class.getDeclaredMethod("getSharedFlag", int.class);
        flag.setAccessible(true);
        JsonArray output = new JsonArray();
        try (var reader = Files.newBufferedReader(Path.of(args[0]))) {
            for (var input : JsonParser.parseReader(reader).getAsJsonArray()) {
                var c = input.getAsJsonObject();
                EntityType<?> type = BuiltInRegistries.ENTITY_TYPE.getValue(Identifier.parse(c.get("kind").getAsString()));
                Entity entity = type.create(level, new EntitySpawnRequest(EntitySpawnReason.LOAD, true));
                entity.load(TagValueInput.create(ProblemReporter.DISCARDING, ParityData.access,
                    TagParser.parseCompoundFully(c.get("nbt").getAsString())));
                output.add((Boolean) flag.invoke(entity, 6));
            }
        }
        Files.writeString(Path.of(args[1]), output.toString());
        System.exit(0);
    }
}
