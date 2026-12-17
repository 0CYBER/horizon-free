package dev.horizonlab.parity;

import java.io.PrintWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.entity.decoration.HangingEntity;

/** Probe the actual virtual method and Java class hierarchy, not registry tags. */
public final class VanillaEntityPistonOracle {
    private static void row(PrintWriter out, String name, Entity entity) {
        out.println(name + " " + entity.getPistonPushReaction().name() + " " + (entity instanceof HangingEntity));
    }

    public static void main(String[] args) throws Exception {
        var level = VanillaEntityComponentsOracle.createLevel();
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[0])))) {
            for (var name : new String[] {
                "area_effect_cloud", "block_display", "item_display", "text_display", "interaction",
                "marker", "ominous_item_spawner", "painting", "item_frame", "glow_item_frame",
                "leash_knot", "cushion", "pig"
            }) {
                var type = BuiltInRegistries.ENTITY_TYPE.getValue(Identifier.parse("minecraft:" + name));
                row(out, name, type.create(level, EntitySpawnReason.LOAD));
            }
            var stand = new ArmorStand(level, 0, 0, 0);
            var marker = ArmorStand.class.getDeclaredMethod("setMarker", boolean.class);
            marker.setAccessible(true);
            for (boolean value : new boolean[] {false, true, false}) {
                marker.invoke(stand, value);
                row(out, "armor_stand", stand);
            }
        }
    }
}
