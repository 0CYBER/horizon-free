package dev.horizonlab.parity;

import java.util.List;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.util.RandomSource;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.RepeaterBlock;
import net.minecraft.world.level.block.ScaffoldingBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.Fluid;
import net.minecraft.world.level.material.Fluids;

/** Checks the shipped placement and update methods on a client level, without a game window. */
public final class VanillaClientRedstonePreviewOracle {
    static final class World extends ClientLevel {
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
        @Override public BlockState getBlockState(BlockPos pos) { return Blocks.AIR.defaultBlockState(); }
        @Override public boolean removeBlock(BlockPos pos, boolean moved) {
            throw new AssertionError("client placement must not remove powered TNT");
        }
        @Override public void blockEvent(BlockPos pos, Block block, int event, int direction) {
            throw new AssertionError("client placement must not start a piston move");
        }
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var field = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        field.setAccessible(true);
        var unsafe = field.get(null);
        var allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        for (var block : List.of(Blocks.TNT, Blocks.PISTON, Blocks.STICKY_PISTON)) {
            var world = (World) allocate.invoke(unsafe, World.class);
            block.defaultBlockState().onPlace(world, BlockPos.ZERO, Blocks.AIR.defaultBlockState(), false);
        }
        var world = (World) allocate.invoke(unsafe, World.class);
        var random = RandomSource.create(1L);
        var pos = BlockPos.ZERO;
        var air = Blocks.AIR.defaultBlockState();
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
