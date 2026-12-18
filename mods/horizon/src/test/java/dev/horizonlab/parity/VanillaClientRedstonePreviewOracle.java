package dev.horizonlab.parity;

import java.util.ArrayList;
import java.util.List;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.util.RandomSource;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.RepeaterBlock;
import net.minecraft.world.level.block.ScaffoldingBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.material.Fluid;
import net.minecraft.world.level.material.Fluids;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Checks the shipped placement and update methods on a client level, without a game
 * window, and what a redstone ore attack leaves on that client: dust, then the
 * lit state set locally (never for an already lit ore, and never from a
 * right-click use on the client, which is particles only).
 */
public final class VanillaClientRedstonePreviewOracle {
    static final class World extends ClientLevel {
        BlockState stored;
        List<BlockState> sets;
        int particles;
        RandomSource random;

        World() { super(null, null, null, null, 0, 0, null, false, 0, 0); }
        int waterTicks;
        @Override public void scheduleTick(BlockPos pos, Block block, int delay) {
            throw new AssertionError("client scheduled " + block);
        }
        @Override public void scheduleTick(BlockPos pos, Fluid fluid, int delay) {
            if (fluid != Fluids.WATER || delay != 5) throw new AssertionError("unexpected fluid tick");
            waterTicks++;
        }
        @Override public boolean isClientSide() { return true; }
        @Override public boolean hasNeighborSignal(BlockPos pos) { return true; }
        @Override public BlockState getBlockState(BlockPos pos) {
            return pos.equals(BlockPos.ZERO) ? stored : Blocks.AIR.defaultBlockState();
        }
        @Override public boolean setBlock(BlockPos pos, BlockState state, int flags, int recursionLeft) {
            if (pos.equals(BlockPos.ZERO)) {
                sets.add(state);
                stored = state;
            }
            return true;
        }
        @Override public void addParticle(ParticleOptions options, double x, double y, double z,
                double xSpeed, double ySpeed, double zSpeed) {
            particles++;
        }
        @Override public RandomSource getRandom() { return random; }
        @Override public boolean removeBlock(BlockPos pos, boolean moved) {
            throw new AssertionError("client placement must not remove powered TNT");
        }
        @Override public void blockEvent(BlockPos pos, Block block, int event, int direction) {
            throw new AssertionError("client placement must not start a piston move");
        }
    }

    static World world(Object unsafe, java.lang.reflect.Method allocate, BlockState stored) throws Exception {
        var world = (World) allocate.invoke(unsafe, World.class);
        // allocateInstance runs no constructor and no field initializers.
        world.stored = stored;
        world.sets = new ArrayList<>();
        world.random = RandomSource.create(0L);
        return world;
    }

    static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var field = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        field.setAccessible(true);
        var unsafe = field.get(null);
        var allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        for (var block : List.of(Blocks.TNT, Blocks.PISTON, Blocks.STICKY_PISTON)) {
            var world = world(unsafe, allocate, Blocks.AIR.defaultBlockState());
            block.defaultBlockState().onPlace(world, BlockPos.ZERO, Blocks.AIR.defaultBlockState(), false);
        }
        for (var block : List.of(Blocks.REDSTONE_ORE, Blocks.DEEPSLATE_REDSTONE_ORE)) {
            for (boolean lit : List.of(false, true)) {
                var state = block.defaultBlockState().setValue(BlockStateProperties.LIT, lit);
                var world = world(unsafe, allocate, state);
                state.attack(world, BlockPos.ZERO, null);
                check(world.particles > 0, block + " attack must spawn the redstone dust");
                if (lit) {
                    check(world.sets.isEmpty(), "attacking a lit " + block + " must not set it again");
                } else {
                    var expected = state.setValue(BlockStateProperties.LIT, true);
                    check(world.sets.equals(List.of(expected)),
                            "attacking unlit " + block + " must set it lit once, got " + world.sets);
                }
            }
            // useItemOn on the client is particles only: the ore is not lit.
            var state = block.defaultBlockState();
            var world = world(unsafe, allocate, state);
            state.useItemOn(new ItemStack(Items.STICK), world, null, InteractionHand.MAIN_HAND,
                    new BlockHitResult(new Vec3(0.5, 0.5, 1.5), Direction.NORTH, BlockPos.ZERO, false));
            check(world.particles > 0, "using " + block + " on the client must spawn the dust");
            check(world.sets.isEmpty(), "using unlit " + block + " on the client must not light it");
        }
        var pos = BlockPos.ZERO;
        var air = Blocks.AIR.defaultBlockState();
        var world = world(unsafe, allocate, air);
        var random = RandomSource.create(1L);
        var locked = Blocks.REPEATER.defaultBlockState().setValue(RepeaterBlock.LOCKED, true);
        if (locked.updateShape(world, world, pos, Direction.WEST, pos.west(), air, random) != locked) {
            throw new AssertionError("client unlocked a repeater");
        }
        if (!locked.updateShape(world, world, pos, Direction.DOWN, pos.below(), air, random).isAir()) {
            throw new AssertionError("repeater ignored its missing support");
        }
        var wet = Blocks.SCAFFOLDING.defaultBlockState().setValue(ScaffoldingBlock.WATERLOGGED, true);
        wet.updateShape(world, world, pos, Direction.WEST, pos.west(), air, random);
        if (world.waterTicks != 1) throw new AssertionError("missing water tick");
    }
}
