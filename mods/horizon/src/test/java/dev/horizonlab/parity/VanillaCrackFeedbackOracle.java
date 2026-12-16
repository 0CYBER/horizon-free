package dev.horizonlab.parity;

import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.ServerboundPlayerActionPacket.Action;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.level.ServerPlayerGameMode;
import net.minecraft.server.network.ServerGamePacketListenerImpl;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.block.state.BlockState;

/** Calls the pinned game mode's actual crack calculation, STOP and ABORT.
 * World storage, the player's range check and block destruction are controlled
 * providers; no server, connection, save, or game loop is started. The
 * above-build-limit sequence (the second output) also records the block
 * corrections sent to the player and the dig in progress after each action,
 * in and out of reach.
 */
public final class VanillaCrackFeedbackOracle {
    static final class State extends BlockState {
        float speed;
        State() { super(null, null, null); }
        @Override public boolean isAir() { return false; }
        @Override public float getDestroyProgress(Player player, BlockGetter world, BlockPos pos) {
            return speed;
        }
    }

    static final class Level extends ServerLevel {
        State state;
        List<Integer> stages;
        Level() { super(null, null, null, null, null, null, false, 0L, List.of(), false); }
        @Override public BlockState getBlockState(BlockPos pos) { return state; }
        @Override public void destroyBlockProgress(int id, BlockPos pos, int stage) {
            stages.add(stage < 0 ? 255 : stage);
        }
    }

    static final class Observer extends ServerPlayer {
        Level world;
        boolean inRange = true;
        Observer() { super(null, null, null, null); }
        @Override public ServerLevel level() { return world; }
        @Override public boolean isWithinBlockInteractionRange(BlockPos pos, double buffer) { return inRange; }
    }

    /** Records the heights of the block corrections sent to the player. */
    static final class Connection extends ServerGamePacketListenerImpl {
        List<Integer> corrections;
        Connection() { super(null, null, null, null); }
        @Override public void send(Packet<?> packet) {
            if (packet.getClass().getSimpleName().equals("ClientboundBlockUpdatePacket")) {
                corrections.add(packetPos(packet));
            }
        }
    }

    static int packetPos(Object packet) {
        try {
            var pos = (BlockPos) packet.getClass().getMethod("getPos").invoke(packet);
            return pos.getY();
        } catch (NoSuchMethodException e) {
            for (var type = packet.getClass(); type != null; type = type.getSuperclass()) {
                try {
                    var field = type.getDeclaredField("pos");
                    field.setAccessible(true);
                    return ((BlockPos) field.get(packet)).getY();
                } catch (NoSuchFieldException | IllegalAccessException ignored) {
                }
            }
            throw new AssertionError("no pos on " + packet.getClass());
        } catch (ReflectiveOperationException e) {
            throw new AssertionError(e);
        }
    }

    /** The destroy clock as `{destroyY, destroyProgressStart}`: retained
     * after a dig ends (an ABORT does not clear either field), `-1`/`0`
     * before any dig. */
    static int[] digState(ServerPlayerGameMode mode) throws Exception {
        var startField = ServerPlayerGameMode.class.getDeclaredField("destroyProgressStart");
        startField.setAccessible(true);
        int start = startField.getInt(mode);
        var posField = ServerPlayerGameMode.class.getDeclaredField("destroyPos");
        posField.setAccessible(true);
        var pos = (BlockPos) posField.get(mode);
        return new int[] {pos == null ? -1 : pos.getY(), start};
    }

    static final class Mode extends ServerPlayerGameMode {
        Mode(ServerPlayer player) { super(player); }
        @Override public boolean destroyBlock(BlockPos pos) { return true; }
    }

    static void set(ServerPlayerGameMode mode, String name, Object value) throws Exception {
        Field field = ServerPlayerGameMode.class.getDeclaredField(name);
        field.setAccessible(true);
        field.set(mode, value);
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var type = Class.forName("sun.misc.Unsafe");
        var access = type.getDeclaredField("theUnsafe");
        access.setAccessible(true);
        var unsafe = access.get(null);
        var allocate = type.getMethod("allocateInstance", Class.class);
        var level = (Level) allocate.invoke(unsafe, Level.class);
        var player = (Observer) allocate.invoke(unsafe, Observer.class);
        var state = (State) allocate.invoke(unsafe, State.class);
        level.state = state;
        level.stages = new ArrayList<>();
        player.world = level;
        player.inRange = true;
        player.setId(1);
        var mode = new Mode(player);
        var pos = new BlockPos(0, 100, 0);
        var increment = ServerPlayerGameMode.class.getDeclaredMethod(
            "incrementDestroyProgress", BlockState.class, BlockPos.class, int.class);
        increment.setAccessible(true);
        // The START branch uses this same stage calculation for the first hit.
        for (int tick = 0; tick <= 3; tick++) {
            state.speed = tick == 0 || tick == 2 ? 1.0f / 1.5f / 100.0f : 8.0f / 1.5f / 30.0f;
            increment.invoke(mode, state, pos, tick);
        }
        set(mode, "gameTicks", 103);
        set(mode, "destroyProgressStart", 100);
        set(mode, "destroyPos", pos);
        mode.handleBlockBreakAction(pos, Action.STOP_DESTROY_BLOCK, Direction.UP, 319, 1);
        state.speed = 1.0f / 1.5f / 100.0f;
        set(mode, "lastSentState", -1);
        increment.invoke(mode, state, pos, 0);
        mode.handleBlockBreakAction(pos, Action.ABORT_DESTROY_BLOCK, Direction.UP, 319, 1);
        // Out of reach ("too far"): STOP is ignored and the active dig stands, so the
        // ABORT that follows still ends it (one clear stage, for the dig's own block).
        player.inRange = false;
        set(mode, "gameTicks", 103);
        set(mode, "destroyProgressStart", 100);
        set(mode, "destroyPos", pos);
        set(mode, "isDestroyingBlock", true);
        mode.handleBlockBreakAction(pos, Action.STOP_DESTROY_BLOCK, Direction.UP, 319, 1);
        mode.handleBlockBreakAction(pos, Action.ABORT_DESTROY_BLOCK, Direction.UP, 319, 1);
        Files.writeString(Path.of(args[0]), level.stages.toString());
        if (args.length > 1) {
            var connection = (Connection) allocate.invoke(unsafe, Connection.class);
            connection.corrections = new ArrayList<>();
            player.connection = connection;
            var above = new BlockPos(0, 320, 0);
            Action change = null;
            for (var action : Action.values()) {
                if (action.name().contains("CHANGE")) {
                    change = action;
                }
            }
            if (change == null) {
                throw new AssertionError("no CHANGE destroy action");
            }
            var trace = new ArrayList<String>();
            // In reach, every action above the limit is sent the block back
            // and the dig in progress at 319 is left untouched.
            player.inRange = true;
            set(mode, "gameTicks", 100);
            set(mode, "destroyProgressStart", 100);
            set(mode, "destroyPos", new BlockPos(0, 319, 0));
            Object[][] inActions = {
                {Action.START_DESTROY_BLOCK, "start"},
                {change, "change"},
                {Action.STOP_DESTROY_BLOCK, "stop"},
                {Action.ABORT_DESTROY_BLOCK, "abort"},
            };
            for (var pair : inActions) {
                connection.corrections.clear();
                mode.handleBlockBreakAction(above, (Action) pair[0], Direction.UP, 319, 1);
                var dig = digState(mode);
                trace.add(String.format("in %s corrections=%s digY=%d digStart=%d",
                    pair[1], connection.corrections, dig[0], dig[1]));
            }
            // Out of reach the limit is never tested: a START starts nothing
            // and an ABORT ends the dig in progress at 100, with no correction.
            player.inRange = false;
            set(mode, "destroyProgressStart", 0);
            set(mode, "destroyPos", null);
            connection.corrections.clear();
            mode.handleBlockBreakAction(above, Action.START_DESTROY_BLOCK, Direction.UP, 319, 1);
            var dig = digState(mode);
            trace.add(String.format("out start corrections=%s digY=%d digStart=%d",
                connection.corrections, dig[0], dig[1]));
            set(mode, "gameTicks", 100);
            set(mode, "destroyProgressStart", 100);
            set(mode, "destroyPos", new BlockPos(0, 100, 0));
            connection.corrections.clear();
            mode.handleBlockBreakAction(above, Action.ABORT_DESTROY_BLOCK, Direction.UP, 319, 1);
            dig = digState(mode);
            trace.add(String.format("out abort corrections=%s digY=%d digStart=%d",
                connection.corrections, dig[0], dig[1]));
            Files.writeString(Path.of(args[1]), String.join("\n", trace) + "\n");
        }
    }
}
