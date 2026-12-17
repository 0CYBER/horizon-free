package dev.horizonlab.parity;

import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayDeque;
import java.util.List;
import java.util.Optional;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.entity.*;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.VoxelShape;

/** Actual Entity.move and CollisionGetter.findSupportingBlock, with each body's dimensions.
 * Supply just the floor columns; no other entities, border collisions or tick effects. */
public final class VanillaBodySupportOracle {
    private static Field position;

    static final class Floor extends ServerLevel {
        Floor() { super(null, null, null, null, null, null, false, 0L, List.of(), false); }
        WorldBorder border;
        boolean gold;
        @Override public WorldBorder getWorldBorder() { return border; }
        @Override public boolean isClientSide() { return false; }
        @Override public BlockGetter getChunkForCollisions(int x, int z) { return this; }
        @Override public List<VoxelShape> getEntityCollisions(Entity e, AABB box) { return List.of(); }
        @Override public BlockState getBlockState(BlockPos p) {
            if (p.getY() == 199) {
                if (p.getX() == 11) return Blocks.BLUE_ICE.defaultBlockState();
                if (gold && p.getX() == 10) return Blocks.GOLD_BLOCK.defaultBlockState();
            }
            return Blocks.AIR.defaultBlockState();
        }
    }

    static final class Border extends WorldBorder {
        @Override public boolean isInsideCloseToBorder(Entity e, AABB box) { return false; }
    }

    static final class Actor extends Marker {
        Actor() { super(null, null); }
        void init(Floor floor) { setLevel(floor); }
        @Override public void setPos(double x, double y, double z) {
            var next = new Vec3(x, y, z);
            setBoundingBox(getBoundingBox().move(next.subtract(position())));
            try {
                position.set(this, next);
            } catch (IllegalAccessException e) {
                throw new AssertionError(e);
            }
        }
        @Override public void recordMovement(MoverType type, Vec3 v) {}
        @Override public Vec3 getDeltaMovement() { return Vec3.ZERO; }
        @Override public void setDeltaMovement(Vec3 v) {}
        @Override public float maxUpStep() { return 0; }
        @Override public boolean isDescending() { return false; }
        @Override public boolean isClientAuthoritative() { return false; }
        @Override public MoveSimulationType getMoveSimulationType() { return MoveSimulationType.SERVER_AND_CLIENT; }
        @Override protected void checkFallDamage(double dy, boolean grounded, BlockState state, BlockPos p) {}
        @Override public boolean isSuppressingBounce() { return false; }
        @Override protected double getEntityBounciness() { return 0; }
        @Override protected double getEffectiveGravity() { return .04; }
        @Override protected MovementEmission getMovementEmission() { return MovementEmission.NONE; }
        @Override protected float getBlockSpeedFactor() { return 1; }
        String sample(String stage) {
            BlockPos p = getOnPos();
            return stage + " " + onGround() + " " + p.getX() + " " + p.getY() + " " + p.getZ();
        }
    }

    private static Field field(String name) throws ReflectiveOperationException {
        var f = Entity.class.getDeclaredField(name);
        f.setAccessible(true);
        return f;
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var allocator = Class.forName("sun.misc.Unsafe");
        var access = allocator.getDeclaredField("theUnsafe");
        access.setAccessible(true);
        var unsafe = access.get(null);
        var allocate = allocator.getMethod("allocateInstance", Class.class);
        position = field("position");
        var stuck = field("stuckSpeedMultiplier");
        var history = field("movementThisTick");
        var rows = new String[7][9];
        int index = 0;
        for (var type : List.of(EntityTypes.ITEM, EntityTypes.EXPERIENCE_ORB, EntityTypes.OAK_BOAT,
                EntityTypes.MINECART, EntityTypes.ARROW, EntityTypes.FIREWORK_ROCKET, EntityTypes.TNT,
                EntityTypes.FALLING_BLOCK, EntityTypes.TRIDENT)) {
            var floor = (Floor) allocate.invoke(unsafe, Floor.class);
            floor.border = (Border) allocate.invoke(unsafe, Border.class);
            var actor = (Actor) allocate.invoke(unsafe, Actor.class);
            actor.init(floor);
            var feet = new Vec3(10.96, 200, 4.5 + 2 * index);
            position.set(actor, feet);
            actor.setBoundingBox(type.getDimensions().makeBoundingBox(feet));
            stuck.set(actor, Vec3.ZERO);
            history.set(actor, new ArrayDeque<>());
            actor.mainSupportingBlockPos = Optional.empty();
            actor.move(MoverType.SHULKER_BOX, new Vec3(0, -.1, 0));
            rows[0][index] = actor.sample("land");
            floor.gold = true;
            for (int i = 1; i <= 3; i++) rows[i][index] = actor.sample("idle");
            actor.move(MoverType.SHULKER_BOX, Vec3.ZERO);
            rows[4][index] = actor.sample("zero");
            floor.gold = false;
            actor.move(MoverType.SHULKER_BOX, new Vec3(-.75, -.1, 0));
            rows[5][index] = actor.sample("edge");
            actor.move(MoverType.SHULKER_BOX, new Vec3(0, .25, 0));
            rows[6][index] = actor.sample("up");
            index++;
        }
        try (var writer = Files.newBufferedWriter(Path.of(args[0]))) {
            for (var stage : rows) {
                for (var row : stage) {
                    writer.write(row);
                    writer.newLine();
                }
            }
        }
    }
}
