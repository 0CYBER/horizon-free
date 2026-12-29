package dev.horizonlab.parity;

import java.io.BufferedWriter;
import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.concurrent.atomic.AtomicLong;
import java.util.stream.Stream;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.ByteArrayTag;
import net.minecraft.nbt.ByteTag;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.DoubleTag;
import net.minecraft.nbt.FloatTag;
import net.minecraft.nbt.IntArrayTag;
import net.minecraft.nbt.IntTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.nbt.LongArrayTag;
import net.minecraft.nbt.LongTag;
import net.minecraft.nbt.ShortTag;
import net.minecraft.nbt.StringTag;
import net.minecraft.nbt.Tag;
import net.minecraft.server.level.ServerChunkCache;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.ticks.ScheduledTick;

/**
 * The dumper behind {@link StateDumpAgent}: all Minecraft-typed code lives here so the agent's own
 * class can stay free of game references (verifying it at premain would load ServerLevel before the
 * transformer is registered). Loaded reflectively on the first hooked tick.
 */
public final class StateDump {
    private static BufferedWriter out;
    private static long uniquifier;
    private static long entityId;
    private static long levelSeed;
    private static boolean syncParams;
    private static boolean synced;
    private static boolean failed;
    // Dedicated server thread, one level at a time. Capture identity before tick/rideTick
    // can discard or transform the entity; getAllEntities() cannot recover this sequence.
    private static final StringBuilder dispatch = StateDumpAgent.DISPATCH ? new StringBuilder() : null;

    public static void tickRoot(Entity entity) {
        dispatch(entity, false);
    }

    public static void tickPassenger(Entity entity) {
        dispatch(entity, true);
    }

    private static void dispatch(Entity entity, boolean passenger) {
        if (!dispatch.isEmpty()) dispatch.append(',');
        dispatch.append("{\"passenger\":").append(passenger);
        dispatch.append(",\"type\":").append(quoted(BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()).toString()));
        dispatch.append(",\"uuid\":").append(quoted(entity.getUUID().toString())).append('}');
        entity.commonTick();
    }

    private static Field entityRandom;
    private static Field levelRandValue;
    private static Field legacySeed;
    private static Field legacyGaussian;
    private static Field gaussianNext;
    private static Field gaussianHave;

    /** The rewritten ServerLevel.tick's entry hook. */
    public static void beforeTick(Object object) {
        if (dispatch != null) dispatch.setLength(0);
        ServerLevel level = (ServerLevel) object;
        // The startup tick can consume level draws before the console freezes the server.
        // Like Horizon's digest-sync, reset once on the server thread while the game is idle.
        // A stepped tick is still marked frozen, but runsNormally() is true for that tick.
        if (syncParams && !synced && Level.OVERWORLD.equals(level.dimension())
                && level.tickRateManager().isFrozen() && !level.tickRateManager().runsNormally()) {
            try {
                Class.forName("dev.horizonlab.parity.SeedAgent").getMethod("setUniquifier", long.class)
                    .invoke(null, uniquifier);
                var counter = ServerLevel.class.getDeclaredField("ENTITY_COUNTER");
                counter.setAccessible(true);
                ((java.util.concurrent.atomic.AtomicInteger) counter.get(null)).set((int) entityId);
                level.getRandom().setSeed(levelSeed);
                synced = true;
                System.out.println("StateDumpAgent synced " + uniquifier + " " + entityId + " " + levelSeed);
            } catch (Throwable error) {
                fail("seed sync", error);
            }
        }
    }

    /** The rewritten ServerLevel.tick's exit hook: one JSONL line per tick. */
    public static void afterTick(Object object) {
        ServerLevel level = (ServerLevel) object;
        try {
            String line = dump(level);
            synchronized (StateDump.class) {
                out.write(line);
                out.write('\n');
                out.flush();
            }
        } catch (Throwable error) {
            fail("dump", error);
        }
    }

    private static void fail(String what, Throwable error) {
        if (!failed) {
            failed = true;
            System.err.println("StateDumpAgent " + what + " failed:");
            error.printStackTrace();
        }
        Runtime.getRuntime().halt(4);
    }

    /** Opens the dump file and parses the sync parameters (the agent's premain option). */
    public static void open(String options) {
        String[] parts = options == null ? new String[0] : options.split("\\|", -1);
        if (parts.length == 0 || parts[0].isEmpty() || (parts.length != 1 && parts.length != 4)) {
            throw new IllegalStateException("StateDumpAgent needs a dump path[,uniquifier,entityId,levelSeed]");
        }
        if (parts.length == 4) {
            uniquifier = Long.parseLong(parts[1]);
            entityId = Long.parseLong(parts[2]);
            levelSeed = Long.parseLong(parts[3]);
            syncParams = true;
        }
        try {
            out = Files.newBufferedWriter(Path.of(parts[0]), StandardCharsets.UTF_8);
        } catch (IOException e) {
            throw new IllegalStateException("StateDumpAgent cannot open " + parts[0], e);
        }
    }

    // ---- the dump itself ----

    private static String dump(ServerLevel level) throws Exception {
        StringBuilder sb = new StringBuilder(8192);
        sb.append("{\"block_entities\":[");
        List<BlockEntity> blockEntities = new ArrayList<>();
        ((ServerChunkCache) level.getChunkSource()).chunkMap.forEachBlockTickingChunk(
            (LevelChunk chunk) -> blockEntities.addAll(chunk.getBlockEntities().values()));
        blockEntities.sort(Comparator.comparingInt((BlockEntity be) -> be.getBlockPos().getX())
            .thenComparingInt(be -> be.getBlockPos().getY()).thenComparingInt(be -> be.getBlockPos().getZ()));
        boolean first = true;
        var registries = level.registryAccess();
        for (BlockEntity be : blockEntities) {
            if (!first) sb.append(',');
            first = false;
            BlockPos pos = be.getBlockPos();
            sb.append("{\"data\":").append(nbtJson(be.saveWithoutMetadata(registries)));
            sb.append(",\"pos\":[").append(pos.getX()).append(',').append(pos.getY()).append(',').append(pos.getZ()).append(']');
            sb.append(",\"type\":").append(quoted(BuiltInRegistries.BLOCK_ENTITY_TYPE.getKey(be.getType()).toString())).append('}');
        }
        sb.append("],\"counters\":{\"next_entity\":");
        var counter = ServerLevel.class.getDeclaredField("ENTITY_COUNTER");
        counter.setAccessible(true);
        sb.append(((java.util.concurrent.atomic.AtomicInteger) counter.get(null)).get() + 1);
        sb.append("},\"dimension\":").append(quoted(level.dimension().identifier().toString()));
        if (dispatch != null) {
            sb.append(",\"dispatch\":");
            if (level.tickRateManager().runsNormally() || !dispatch.isEmpty()) {
                sb.append('[').append(dispatch).append(']');
            } else {
                sb.append("null");
            }
        }
        sb.append(",\"entities\":[");
        first = true;
        for (Entity entity : level.getAllEntities()) {
            if (!first) sb.append(',');
            first = false;
            sb.append(entityJson(entity));
        }
        sb.append("],\"level_random\":").append(randomJson(level.getRandom()));
        if (levelRandValue == null) {
            levelRandValue = Level.class.getDeclaredField("randValue");
            levelRandValue.setAccessible(true);
        }
        sb.append(",\"rand_value\":").append(levelRandValue.getInt(level));
        sb.append(",\"scheduled_ticks\":{\"block\":").append(ticksJson(level.getBlockTicks(), BuiltInRegistries.BLOCK));
        sb.append(",\"fluid\":").append(ticksJson(level.getFluidTicks(), BuiltInRegistries.FLUID));
        sb.append("},\"tick\":").append(level.getGameTime());
        sb.append(",\"version\":1}");
        return sb.toString();
    }

    private static String entityJson(Entity entity) throws Exception {
        Vec3 pos = entity.position();
        Vec3 motion = entity.getDeltaMovement();
        StringBuilder sb = new StringBuilder(256);
        sb.append("{\"health\":");
        sb.append(entity instanceof LivingEntity living ? number((double) living.getHealth()) : "null");
        sb.append(",\"id\":").append(entity.getId());
        sb.append(",\"motion\":[").append(number(pos2(motion, 0))).append(',').append(number(pos2(motion, 1))).append(',').append(number(pos2(motion, 2))).append(']');
        sb.append(",\"pos\":[").append(number(pos.x)).append(',').append(number(pos.y)).append(',').append(number(pos.z)).append(']');
        sb.append(",\"random\":");
        if (entityRandom == null) {
            entityRandom = Entity.class.getDeclaredField("random");
            entityRandom.setAccessible(true);
        }
        sb.append(randomJson((RandomSource) entityRandom.get(entity)));
        sb.append(",\"rotation\":[").append(number((double) entity.getYRot())).append(',').append(number((double) entity.getXRot())).append(']');
        sb.append(",\"type\":").append(quoted(BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()).toString()));
        sb.append(",\"uuid\":").append(quoted(entity.getUUID().toString()));
        sb.append('}');
        return sb.toString();
    }

    private static double pos2(Vec3 v, int i) {
        return i == 0 ? v.x : i == 1 ? v.y : v.z;
    }

    private static String randomJson(RandomSource random) throws Exception {
        if (random instanceof LegacyRandomSource) {
            if (legacySeed == null) {
                legacySeed = LegacyRandomSource.class.getDeclaredField("seed");
                legacySeed.setAccessible(true);
                legacyGaussian = LegacyRandomSource.class.getDeclaredField("gaussianSource");
                legacyGaussian.setAccessible(true);
            }
            Object gaussian = legacyGaussian.get(random);
            if (gaussianNext == null) {
                gaussianNext = gaussian.getClass().getDeclaredField("nextNextGaussian");
                gaussianNext.setAccessible(true);
                gaussianHave = gaussian.getClass().getDeclaredField("haveNextNextGaussian");
                gaussianHave.setAccessible(true);
            }
            long state = ((AtomicLong) legacySeed.get(random)).get();
            String cached = gaussianHave.getBoolean(gaussian)
                ? Long.toUnsignedString(Double.doubleToRawLongBits(gaussianNext.getDouble(gaussian)))
                : "null";
            return "{\"cached_gaussian_bits\":" + cached + ",\"state\":" + state + "}";
        }
        return "{\"impl\":" + quoted(random.getClass().getSimpleName()) + "}";
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static String ticksJson(Object ticks, net.minecraft.core.Registry registry) throws Exception {
        Field containers = ticks.getClass().getDeclaredField("allContainers");
        containers.setAccessible(true);
        Iterable<?> values = (Iterable<?>) containers.get(ticks).getClass().getMethod("values").invoke(containers.get(ticks));
        List<ScheduledTick> all = new ArrayList<>();
        for (Object container : values) {
            Stream stream = (Stream) container.getClass().getMethod("getAll").invoke(container);
            stream.forEach(t -> all.add((ScheduledTick) t));
        }
        List<String[]> rows = new ArrayList<>();
        for (ScheduledTick tick : all) {
            String type = registry.getKey(tick.type()).toString();
            BlockPos pos = tick.pos();
            rows.add(new String[] {
                Long.toString(tick.triggerTick()), type,
                Integer.toString(pos.getX()), Integer.toString(pos.getY()), Integer.toString(pos.getZ()),
                Integer.toString(tick.priority().getValue()), Long.toString(tick.subTickOrder())});
        }
        rows.sort(Comparator.comparingLong((String[] r) -> Long.parseLong(r[0]))
            .thenComparing(r -> r[1])
            .thenComparingInt(r -> Integer.parseInt(r[2]))
            .thenComparingInt(r -> Integer.parseInt(r[3]))
            .thenComparingInt(r -> Integer.parseInt(r[4]))
            .thenComparingInt(r -> Integer.parseInt(r[5]))
            .thenComparingLong(r -> Long.parseLong(r[6])));
        StringBuilder sb = new StringBuilder("[");
        boolean first = true;
        for (String[] r : rows) {
            if (!first) sb.append(',');
            first = false;
            sb.append("{\"pos\":[").append(r[2]).append(',').append(r[3]).append(',').append(r[4]).append(']');
            sb.append(",\"priority\":").append(r[5]);
            sb.append(",\"sub_tick_order\":").append(r[6]);
            sb.append(",\"trigger_tick\":").append(r[0]);
            sb.append(",\"type\":").append(quoted(r[1])).append('}');
        }
        return sb.append(']').toString();
    }

    private static String nbtJson(Tag tag) {
        StringBuilder sb = new StringBuilder();
        writeTag(sb, tag);
        return sb.toString();
    }

    private static void writeTag(StringBuilder sb, Tag tag) {
        if (tag instanceof CompoundTag compound) {
            List<String> keys = new ArrayList<>(compound.keySet());
            keys.sort(null);
            sb.append("{\"$c\":{");
            boolean first = true;
            for (String key : keys) {
                if (!first) sb.append(',');
                first = false;
                sb.append(quoted(key)).append(':');
                writeTag(sb, compound.get(key));
            }
            sb.append("}}");
        } else if (tag instanceof ListTag list) {
            sb.append("{\"$list\":[");
            boolean first = true;
            for (Tag element : list) {
                if (!first) sb.append(',');
                first = false;
                writeTag(sb, element);
            }
            sb.append("]}");
        } else if (tag instanceof ByteTag byteTag) {
            sb.append("{\"$b\":").append(byteTag.byteValue()).append('}');
        } else if (tag instanceof ShortTag shortTag) {
            sb.append("{\"$s\":").append(shortTag.shortValue()).append('}');
        } else if (tag instanceof IntTag intTag) {
            sb.append("{\"$i\":").append(intTag.intValue()).append('}');
        } else if (tag instanceof LongTag longTag) {
            sb.append("{\"$l\":").append(longTag.longValue()).append('}');
        } else if (tag instanceof FloatTag floatTag) {
            sb.append("{\"$f\":").append(number((double) floatTag.floatValue())).append('}');
        } else if (tag instanceof DoubleTag doubleTag) {
            sb.append("{\"$d\":").append(number(doubleTag.doubleValue())).append('}');
        } else if (tag instanceof StringTag stringTag) {
            sb.append("{\"$str\":").append(quoted(stringTag.value())).append('}');
        } else if (tag instanceof ByteArrayTag array) {
            sb.append("{\"$ba\":[");
            byte[] values = array.getAsByteArray();
            for (int i = 0; i < values.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(values[i]);
            }
            sb.append("]}");
        } else if (tag instanceof IntArrayTag array) {
            sb.append("{\"$ia\":[");
            int[] values = array.getAsIntArray();
            for (int i = 0; i < values.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(values[i]);
            }
            sb.append("]}");
        } else if (tag instanceof LongArrayTag array) {
            sb.append("{\"$la\":[");
            long[] values = array.getAsLongArray();
            for (int i = 0; i < values.length; i++) {
                if (i > 0) sb.append(',');
                sb.append(values[i]);
            }
            sb.append("]}");
        } else {
            sb.append("{\"$end\":null}");
        }
    }

    private static String number(double value) {
        return Double.isFinite(value) ? Double.toString(value) : "null";
    }

    private static String quoted(String value) {
        StringBuilder sb = new StringBuilder(value.length() + 2);
        sb.append('"');
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            switch (c) {
                case '"' -> sb.append("\\\"");
                case '\\' -> sb.append("\\\\");
                case '\n' -> sb.append("\\n");
                case '\r' -> sb.append("\\r");
                case '\t' -> sb.append("\\t");
                case '\b' -> sb.append("\\b");
                case '\f' -> sb.append("\\f");
                default -> {
                    if (c < 0x20) {
                        sb.append(String.format("\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
                }
            }
        }
        return sb.append('"').toString();
    }
}
