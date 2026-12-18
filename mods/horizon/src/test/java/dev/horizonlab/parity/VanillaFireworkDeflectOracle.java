package dev.horizonlab.parity;

import java.io.PrintWriter;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.core.Holder;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.monster.breeze.Breeze;
import net.minecraft.world.entity.projectile.FireworkRocketEntity;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.entity.projectile.ProjectileDeflection;
import net.minecraft.world.level.gameevent.GameEvent;
import net.minecraft.world.phys.EntityHitResult;
import net.minecraft.world.phys.Vec3;

/** Original recording oracle: native rocket collisions with default-tagged Breezes. */
public final class VanillaFireworkDeflectOracle {
    static Field field(Class<?> owner, String name) throws Exception {
        var field = owner.getDeclaredField(name);
        field.setAccessible(true);
        return field;
    }
    static String bits(double value) { return String.format("%016x", Double.doubleToRawLongBits(value)); }
    static String bits(float value) { return String.format("%08x", Float.floatToRawIntBits(value)); }
    static final class World extends ClientLevel {
        int sounds, lands;
        World() { super(null, null, null, null, 0, 0, null, false, 0L, 0); }
        @Override public boolean isClientSide() { return false; }
        @Override public void playSound(Entity except, Entity source, SoundEvent sound,
                SoundSource category, float volume, float pitch) {
            if (sound != SoundEvents.BREEZE_DEFLECT || volume != 1.0F || pitch != 1.0F) {
                throw new AssertionError("Unexpected deflection sound");
            }
            sounds++;
        }
        @Override public void gameEvent(Holder<GameEvent> event, Vec3 pos, GameEvent.Context context) {
            if (event.equals(GameEvent.PROJECTILE_LAND)) lands++;
            else throw new AssertionError("Unexpected game event");
        }
    }
    public static void main(String[] args) throws Exception {
        if (args[0].equals("wall")) {
            wallMain(args[1], args[2]);
            return;
        }
        ParityData.init();
        var unsafeClass = Class.forName("sun.misc.Unsafe");
        var unsafe = field(unsafeClass, "theUnsafe").get(null);
        var allocate = unsafeClass.getMethod("allocateInstance", Class.class);
        var level = field(Entity.class, "level");
        var type = field(Entity.class, "type");
        var position = field(Entity.class, "position");
        var random = field(Entity.class, "random");
        var yRot = field(Entity.class, "yRot");
        var yRotO = field(Entity.class, "yRotO");
        var collision = Projectile.class.getDeclaredMethod("hitTargetOrDeflectSelf", net.minecraft.world.phys.HitResult.class);
        collision.setAccessible(true);
        var world = (World) allocate.invoke(unsafe, World.class);
        var breezes = new Breeze[2];
        for (int i = 0; i < breezes.length; i++) {
            breezes[i] = (Breeze) allocate.invoke(unsafe, Breeze.class);
            type.set(breezes[i], EntityTypes.BREEZE);
            level.set(breezes[i], world);
            position.set(breezes[i], new Vec3(i, 64, 0));
        }
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(args[1]), StandardCharsets.UTF_8))) {
            for (String line : Files.readAllLines(Path.of(args[0]))) {
                var parts = line.split(" ");
                var rocket = (FireworkRocketEntity) allocate.invoke(unsafe, FireworkRocketEntity.class);
                type.set(rocket, EntityTypes.FIREWORK_ROCKET);
                level.set(rocket, world);
                position.set(rocket, Vec3.ZERO);
                random.set(rocket, RandomSource.create(Long.parseLong(parts[0])));
                yRot.setFloat(rocket, Float.parseFloat(parts[1]));
                yRotO.setFloat(rocket, Float.parseFloat(parts[1]));
                rocket.setDeltaMovement(new Vec3(Double.parseDouble(parts[2]), Double.parseDouble(parts[3]), Double.parseDouble(parts[4])));
                var trace = new ArrayList<String>();
                for (int i = 5; i < parts.length; i++) {
                    rocket.needsSync = false;
                    world.sounds = world.lands = 0;
                    var deflection = (ProjectileDeflection) collision.invoke(rocket, new EntityHitResult(breezes[Integer.parseInt(parts[i])]));
                    var velocity = rocket.getDeltaMovement();
                    trace.add(bits(velocity.x) + "," + bits(velocity.y) + "," + bits(velocity.z)
                        + ":" + bits(rocket.getYRot()) + ":" + bits(yRotO.getFloat(rocket))
                        + ":" + world.sounds
                        // The breeze's own deflection is a REVERSE-valued
                        // instance (it plays the deflect sound first).
                        + ":" + (deflection == ProjectileDeflection.NONE ? "NONE" : "REVERSE"));
                }
                trace.add("next:" + bits(((RandomSource) random.get(rocket)).nextFloat()));
                out.println(String.join(" ", trace));
            }
        }
    }

    /** A level of air with one stone wall block, for the rocket's free-flight tick. */
    static final class WallWorld extends ClientLevel {
        int wallX;
        net.minecraft.world.level.chunk.ChunkAccess chunk;
        @Override public net.minecraft.world.level.chunk.ChunkAccess getChunk(int x, int z,
                net.minecraft.world.level.chunk.status.ChunkStatus status, boolean create) { return chunk; }
        WallWorld() { super(null, null, null, null, 0, 0, null, false, 0L, 0); }
        @Override public boolean isClientSide() { return false; }
        @Override public net.minecraft.world.level.block.state.BlockState getBlockState(net.minecraft.core.BlockPos pos) {
            return pos.getX() == wallX && pos.getY() == 64 && pos.getZ() == 0
                ? net.minecraft.world.level.block.Blocks.STONE.defaultBlockState()
                : net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
        }
        @Override public net.minecraft.world.level.material.FluidState getFluidState(net.minecraft.core.BlockPos pos) {
            return net.minecraft.world.level.material.Fluids.EMPTY.defaultFluidState();
        }
        static final net.minecraft.world.TickRateManager TICK_RATE = new net.minecraft.world.TickRateManager();
        @Override public net.minecraft.world.TickRateManager tickRateManager() { return TICK_RATE; }
        @Override public net.minecraft.world.level.border.WorldBorder getWorldBorder() {
            return new net.minecraft.world.level.border.WorldBorder();
        }
        @Override public boolean isRainingAt(net.minecraft.core.BlockPos pos) { return false; }
        @Override public int getMinY() { return -64; }
        @Override public int getMaxY() { return 320; }
        @Override public boolean hasChunkAt(net.minecraft.core.BlockPos pos) { return true; }
        @Override public boolean hasChunk(int x, int z) { return true; }
        @Override public java.util.List<Entity> getEntities(Entity except, net.minecraft.world.phys.AABB bounds,
                java.util.function.Predicate<? super Entity> predicate) { return java.util.List.of(); }
        @Override public java.util.List<net.minecraft.world.phys.shapes.VoxelShape> getEntityCollisions(
                Entity entity, net.minecraft.world.phys.AABB bounds) { return java.util.List.of(); }
        @Override public java.util.List<net.minecraft.world.phys.shapes.VoxelShape> getBlockCollisions(
                Entity entity, net.minecraft.world.phys.AABB bounds) {
            var shapes = new java.util.ArrayList<net.minecraft.world.phys.shapes.VoxelShape>();
            for (var pos : net.minecraft.core.BlockPos.betweenClosed(
                    net.minecraft.core.BlockPos.containing(bounds.minX, bounds.minY, bounds.minZ),
                    net.minecraft.core.BlockPos.containing(bounds.maxX, bounds.maxY, bounds.maxZ))) {
                var state = getBlockState(pos);
                if (!state.isAir()) {
                    var shape = state.getCollisionShape(this, pos);
                    if (!shape.isEmpty()) shapes.add(shape.move(pos.getX(), pos.getY(), pos.getZ()));
                }
            }
            return shapes;
        }
        @Override public void playSound(Entity except, double x, double y, double z, SoundEvent sound,
                SoundSource category, float volume, float pitch) {}
        @Override public void playSound(Entity except, Entity source, SoundEvent sound,
                SoundSource category, float volume, float pitch) {}
        @Override public void gameEvent(Holder<GameEvent> event, Vec3 pos, GameEvent.Context context) {}
        @Override public void broadcastEntityEvent(Entity entity, byte event) {}
    }

    static Object serializerNamed(Class<?> serial, String name) {
        try {
            return serial.getField(name).get(null);
        } catch (Exception e) {
            return null;
        }
    }

    /** Synched data for an allocated rocket: every accessor in its hierarchy at its default. */
    static net.minecraft.network.syncher.SynchedEntityData entityData(FireworkRocketEntity rocket) throws Exception {
        var serial = net.minecraft.network.syncher.EntityDataSerializers.class;
        var byId = new java.util.TreeMap<Integer, net.minecraft.network.syncher.SynchedEntityData.DataItem<?>>();
        net.minecraft.network.syncher.EntityDataAccessor<?> any = null;
        for (Class<?> owner = FireworkRocketEntity.class; owner != null; owner = owner.getSuperclass()) {
            for (var f : owner.getDeclaredFields()) {
                if (f.getType() != net.minecraft.network.syncher.EntityDataAccessor.class
                        || !java.lang.reflect.Modifier.isStatic(f.getModifiers())) continue;
                f.setAccessible(true);
                var accessor = (net.minecraft.network.syncher.EntityDataAccessor<?>) f.get(null);
                any = accessor;
                Object value = null;
                var serializer = accessor.serializer();
                if (serializer == serializerNamed(serial, "BYTE")) value = (byte) 0;
                else if (serializer == serializerNamed(serial, "INT")) value = 0;
                else if (serializer == serializerNamed(serial, "FLOAT")) value = 0.0F;
                else if (serializer == serializerNamed(serial, "BOOLEAN")) value = false;
                else if (serializer == serializerNamed(serial, "ITEM_STACK")) value = net.minecraft.world.item.ItemStack.EMPTY;
                else if (serializer == serializerNamed(serial, "POSE")) value = net.minecraft.world.entity.Pose.STANDING;
                else if (serializer == serializerNamed(serial, "OPTIONAL_UNSIGNED_INT")) value = java.util.OptionalInt.empty();
                byId.put(accessor.id(), new net.minecraft.network.syncher.SynchedEntityData.DataItem(accessor, value));
            }
        }
        var items = new net.minecraft.network.syncher.SynchedEntityData.DataItem<?>[byId.lastKey() + 1];
        for (int i = 0; i < items.length; i++) {
            var item = byId.get(i);
            items[i] = item != null ? item
                : new net.minecraft.network.syncher.SynchedEntityData.DataItem<>(any, null);
        }
        var ctor = net.minecraft.network.syncher.SynchedEntityData.class.getDeclaredConstructor(
            net.minecraft.network.syncher.SyncedDataHolder.class,
            net.minecraft.network.syncher.SynchedEntityData.DataItem[].class);
        ctor.setAccessible(true);
        return ctor.newInstance(rocket, items);
    }

    /**
     * One free-flight tick per case (`wallX horizontalCollision x y z vx vy vz`):
     * the shipped tick accelerates the motion, moves, and restores the
     * accelerated motion even when the wall stopped the move. Prints the
     * position, the restored motion and the wall flag, bit-exact.
     */
    static void wallMain(String inputPath, String outputPath) throws Exception {
        ParityData.init();
        var unsafeClass = Class.forName("sun.misc.Unsafe");
        var unsafe = field(unsafeClass, "theUnsafe").get(null);
        var allocate = unsafeClass.getMethod("allocateInstance", Class.class);
        var level = field(Entity.class, "level");
        var type = field(Entity.class, "type");
        var position = field(Entity.class, "position");
        var random = field(Entity.class, "random");
        var blockPosition = field(Entity.class, "blockPosition");
        var chunkPosition = field(Entity.class, "chunkPosition");
        var dimensions = field(Entity.class, "dimensions");
        var dataField = field(Entity.class, "entityData");
        var leftOwner = field(Projectile.class, "leftOwner");
        var hasBeenShot = field(Projectile.class, "hasBeenShot");
        var life = field(FireworkRocketEntity.class, "life");
        var lifetime = field(FireworkRocketEntity.class, "lifetime");
        var firstTick = field(Entity.class, "firstTick");
        var world = (WallWorld) allocate.invoke(unsafe, WallWorld.class);
        field(net.minecraft.world.level.Level.class, "random").set(world, RandomSource.create(0));
        var biome = net.minecraft.core.Holder.Reference.createStandAlone(
            new net.minecraft.core.HolderOwner<net.minecraft.world.level.biome.Biome>() {},
            net.minecraft.world.level.biome.Biomes.PLAINS);
        var ids = new net.minecraft.core.IdMapper<net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>>();
        ids.add(biome);
        var factory = new net.minecraft.world.level.chunk.PalettedContainerFactory(
            net.minecraft.world.level.chunk.Strategy.createForBlockStates(net.minecraft.world.level.block.Block.BLOCK_STATE_REGISTRY),
            net.minecraft.world.level.block.Blocks.AIR.defaultBlockState(), null,
            net.minecraft.world.level.chunk.Strategy.createForBiomes(ids), biome, null);
        world.chunk = new net.minecraft.world.level.chunk.ProtoChunk(
            new net.minecraft.world.level.ChunkPos(0, 0),
            net.minecraft.world.level.chunk.UpgradeData.EMPTY,
            net.minecraft.world.level.LevelHeightAccessor.create(-64, 384), factory, null);
        var size = net.minecraft.world.entity.EntityDimensions.scalable(0.25F, 0.25F);
        try (var out = new PrintWriter(Files.newBufferedWriter(Path.of(outputPath), StandardCharsets.UTF_8))) {
            for (String line : Files.readAllLines(Path.of(inputPath))) {
                var parts = line.split(" ");
                world.wallX = Integer.parseInt(parts[0]);
                var rocket = (FireworkRocketEntity) allocate.invoke(unsafe, FireworkRocketEntity.class);
                type.set(rocket, EntityTypes.FIREWORK_ROCKET);
                level.set(rocket, world);
                dimensions.set(rocket, size);
                position.set(rocket, Vec3.ZERO);
                blockPosition.set(rocket, net.minecraft.core.BlockPos.ZERO);
                chunkPosition.set(rocket, new net.minecraft.world.level.ChunkPos(0, 0));
                field(Entity.class, "stuckSpeedMultiplier").set(rocket, Vec3.ZERO);
                field(Entity.class, "movementThisTick").set(rocket, new java.util.ArrayDeque<>());
                field(Entity.class, "passengers").set(rocket, com.google.common.collect.ImmutableList.of());
                field(Entity.class, "interpolationHandler").set(rocket, net.minecraft.world.entity.InterpolationHandler.NO_OP);
                field(Entity.class, "mainSupportingBlockPos").set(rocket, java.util.Optional.empty());
                field(Entity.class, "finalMovementsThisTick").set(rocket, new java.util.ArrayList<>());
                field(Entity.class, "visitedBlocks").set(rocket, new it.unimi.dsi.fastutil.longs.LongOpenHashSet());
                field(Entity.class, "insideEffectCollector").set(rocket,
                    new net.minecraft.world.entity.InsideBlockEffectApplier.StepBasedCollector());
                field(Entity.class, "fluidInteraction").set(rocket, new net.minecraft.world.entity.EntityFluidInteraction(
                    java.util.Set.of(net.minecraft.tags.FluidTags.WATER, net.minecraft.tags.FluidTags.LAVA)));
                field(Entity.class, "levelCallback").set(rocket, new net.minecraft.world.level.entity.EntityInLevelCallback() {
                    @Override public void onMove() {}
                    @Override public void onRemove(Entity.RemovalReason reason) {}
                });
                dataField.set(rocket, entityData(rocket));
                random.set(rocket, RandomSource.create(0));
                leftOwner.setBoolean(rocket, true);
                hasBeenShot.setBoolean(rocket, true);
                life.setInt(rocket, 1);
                lifetime.setInt(rocket, 1000);
                firstTick.setBoolean(rocket, true);
                rocket.setPos(Double.parseDouble(parts[2]), Double.parseDouble(parts[3]), Double.parseDouble(parts[4]));
                rocket.setDeltaMovement(new Vec3(Double.parseDouble(parts[5]), Double.parseDouble(parts[6]), Double.parseDouble(parts[7])));
                rocket.horizontalCollision = parts[1].equals("1");
                rocket.tick();
                var velocity = rocket.getDeltaMovement();
                out.println(bits(rocket.getX()) + "," + bits(rocket.getY()) + "," + bits(rocket.getZ())
                    + ":" + bits(velocity.x) + "," + bits(velocity.y) + "," + bits(velocity.z)
                    + ":" + (rocket.horizontalCollision ? 1 : 0));
            }
        }
    }
}
