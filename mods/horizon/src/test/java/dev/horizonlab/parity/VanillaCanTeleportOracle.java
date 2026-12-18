package dev.horizonlab.parity;

import com.google.common.collect.ImmutableList;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import net.minecraft.core.registries.Registries;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.animal.cow.Cow;
import net.minecraft.world.entity.animal.pig.Pig;
import net.minecraft.world.level.Level;

/**
 * Actual {@code Entity.canTeleport} on unconstructed instances: a pig vehicle, its
 * passengers set directly, and levels allocated with only their dimension key set.
 * No MinecraftServer or world starts; Bootstrap registers the vanilla classes.
 *
 * <p>canTeleport reads only {@code from.dimension()}, {@code to.dimension()}, the
 * vehicle's direct passengers ({@code getPassengers}) and each ServerPlayer
 * passenger's {@code seenCredits}, so those are the only fields set here.
 */
public final class VanillaCanTeleportOracle {
    private static Object unsafe;
    private static java.lang.reflect.Method allocate;
    private static Field dimensionField;
    private static Field passengersField;
    private static Field seenCreditsField;

    private static <T> T allocate(Class<T> type) throws Exception {
        return type.cast(allocate.invoke(unsafe, type));
    }

    private static void setDimension(Level level, ResourceKey<Level> dimension) throws Exception {
        var unsafeType = unsafe.getClass();
        var putObject = unsafeType.getMethod("putObject", Object.class, long.class, Object.class);
        var objectFieldOffset = unsafeType.getMethod("objectFieldOffset", Field.class);
        putObject.invoke(unsafe, level, objectFieldOffset.invoke(unsafe, dimensionField), dimension);
    }

    private static Entity entity(Class<? extends Entity> type, List<Entity> passengers) throws Exception {
        Entity entity = allocate(type);
        passengersField.set(entity, ImmutableList.copyOf(passengers));
        return entity;
    }

    private static ServerPlayer player(boolean seenCredits) throws Exception {
        ServerPlayer player = allocate(ServerPlayer.class);
        passengersField.set(player, ImmutableList.of());
        seenCreditsField.setBoolean(player, seenCredits);
        return player;
    }

    private static Level level(ResourceKey<Level> dimension) throws Exception {
        ServerLevel level = allocate(ServerLevel.class);
        setDimension(level, dimension);
        return level;
    }

    private static boolean canTeleport(boolean direct, boolean seen,
                                       ResourceKey<Level> from, ResourceKey<Level> to) throws Exception {
        Entity vehicle;
        if (direct) {
            vehicle = entity(Pig.class, List.of(player(seen)));
        } else {
            Entity cow = entity(Cow.class, List.of(player(seen)));
            vehicle = entity(Pig.class, List.of(cow));
        }
        return vehicle.canTeleport(level(from), level(to));
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var type = Class.forName("sun.misc.Unsafe");
        var field = type.getDeclaredField("theUnsafe");
        field.setAccessible(true);
        unsafe = field.get(null);
        allocate = type.getMethod("allocateInstance", Class.class);
        dimensionField = Level.class.getDeclaredField("dimension");
        passengersField = Entity.class.getDeclaredField("passengers");
        passengersField.setAccessible(true);
        seenCreditsField = ServerPlayer.class.getDeclaredField("seenCredits");

        var custom = ResourceKey.create(Registries.DIMENSION, Identifier.parse("test:custom"));
        Map<String, Boolean> results = new LinkedHashMap<>();
        results.put("direct_unseen_overworld", canTeleport(true, false, Level.END, Level.OVERWORLD));
        results.put("direct_seen_overworld", canTeleport(true, true, Level.END, Level.OVERWORLD));
        results.put("indirect_unseen_overworld", canTeleport(false, false, Level.END, Level.OVERWORLD));
        results.put("direct_unseen_nether", canTeleport(true, false, Level.END, Level.NETHER));
        results.put("direct_unseen_custom", canTeleport(true, false, Level.END, custom));
        Files.writeString(Path.of(args[0]), new com.google.gson.Gson().toJson(results));
        System.out.println("Actual Entity.canTeleport: 5 cases; no world/server");
    }
}
