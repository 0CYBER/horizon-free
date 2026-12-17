package dev.horizonlab.parity;

import com.google.gson.Gson;
import io.netty.buffer.Unpooled;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.function.Predicate;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.protocol.game.ServerboundMovePlayerPacket.Pos;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.MoverType;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;

/** Player travel, actual moving piston ticks, then the position and flags written by Pos. */
public final class VanillaPlayerPistonOracle {
    static final class Scene extends VanillaPlayerTickOracle.Scene {
        Actor player;

        @Override public boolean isClientSide() { return true; }
        @Override public boolean isRainingAt(BlockPos pos) { return false; }
        @Override public List<Entity> getEntities(Entity except, AABB box, Predicate<? super Entity> test) {
            return player != null && player != except && box.intersects(player.getBoundingBox()) && test.test(player)
                ? List.of(player) : List.of();
        }
        @Override public BlockState getBlockState(BlockPos p) {
            return p.getY() == 63 || (p.getX() == 6 && p.getZ() == 7 && (p.getY() == 64 || p.getY() == 65))
                ? Blocks.STONE.defaultBlockState() : Blocks.AIR.defaultBlockState();
        }
        @Override public Iterable<VoxelShape> getBlockCollisions(Entity entity, AABB box) {
            return List.of(Shapes.box(0, 63, 0, 16, 64, 16), Shapes.box(6, 64, 7, 7, 66, 8));
        }
        @Override public Optional<BlockPos> findSupportingBlock(Entity entity, AABB box) {
            return Optional.of(entity.blockPosition().below());
        }
    }

    static final class Actor extends VanillaPlayerTickOracle.Actor {
        Actor(Scene scene) { super(scene); }
        @Override public GameType gameMode() { return GameType.SURVIVAL; }
        @Override public boolean isLocalPlayer() { return true; }
    }

    static void extend(Scene scene, int y, int z, Direction direction, BlockState block, float progress)
            throws ReflectiveOperationException {
        var pos = new BlockPos(5, y, z);
        var moving = Blocks.MOVING_PISTON.defaultBlockState();
        var piston = new PistonMovingBlockEntity(pos, moving, block, direction, true, false);
        if (progress != 0) {
            var field = PistonMovingBlockEntity.class.getDeclaredField("progress");
            field.setAccessible(true);
            field.setFloat(piston, progress);
        }
        PistonMovingBlockEntity.tick(scene, pos, moving, piston);
    }

    public static void main(String[] args) throws Exception {
        var scene = VanillaPlayerTickOracle.newScene(Scene.class);
        var rows = new ArrayList<Object>();
        for (int z : new int[]{4, 7, 10, 13}) {
            var player = new Actor(scene);
            scene.player = player;
            player.setPos(5.5, 64, z + 0.5);
            player.setOnGround(true);
            player.setDeltaMovement(0, -0.08, 0);
            player.move(MoverType.SELF, player.getDeltaMovement());
            var stone = Blocks.STONE.defaultBlockState();
            if (z == 10) {
                extend(scene, 65, z, Direction.EAST, stone, 0);
                extend(scene, 64, z, Direction.EAST, stone, 0.5F);
            } else if (z == 13) {
                extend(scene, 65, z, Direction.DOWN, stone, 0);
            } else {
                extend(scene, 64, z, Direction.EAST, Blocks.SLIME_BLOCK.defaultBlockState(), 0);
            }
            var buf = new FriendlyByteBuf(Unpooled.buffer());
            try {
                Pos.STREAM_CODEC.encode(buf, new Pos(player.position(), player.onGround(), player.horizontalCollision));
                rows.add(List.of(List.of(buf.readDouble(), buf.readDouble(), buf.readDouble()),
                                 buf.readUnsignedByte(), player.getDeltaMovement().x));
            } finally {
                buf.release();
            }
        }
        Files.writeString(Path.of(args[0]), new Gson().toJson(rows));
        System.exit(0);
    }
}
