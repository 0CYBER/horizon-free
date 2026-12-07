package dev.horizonlab.bench;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.client.Minecraft;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.entity.ComparatorBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/**
 * Dev-only: one machine of tools/redstone_diff.py at a time, in a frozen world. The client frame loop
 * (VanillaBench) freezes the tick, sends the machine's setup commands, waits a second for the server to
 * run them, and then takes turns with the server: one snapshot of the machine as the setup left it, then
 * for each tick {@code tick step 1} and a snapshot of the tick's result. A frozen server still calls
 * {@code ServerLevel.tick} every 50 ms and does nothing in it, so a tick counts only when the game time
 * moved during the call. A snapshot is the box's non-air blocks as "x y z id[property=value,...]", with
 * the properties sorted by name, each comparator's output strength as "x y z signal", and the entities in or beside the box with their position and motion;
 * tools/redstone_diff.py reads them from the events file.
 */
public final class RedstoneDiff {
    private static RedstoneDiff active;

    private final JsonObject machine;
    private final int[] box;
    private final int ticks;
    private final JsonArray snapshots = new JsonArray();
    private long setupAt;
    private boolean setup;
    /** The server may take the snapshot of the machine as set up. */
    private volatile boolean wantStart;
    private volatile boolean started;
    /**
     * Cleared by the server thread after {@link #finished} counts the tick, so a frame that sees it cleared
     * reads the next tick's events and not the stepped tick's again.
     */
    private volatile boolean stepIssued;
    /** The event of this tick to send next, and the state of a click in progress (see {@link #click}). */
    private int eventIndex;
    private boolean clickTeleported;
    private boolean clickQueued;
    private volatile boolean clickDone;
    private JsonArray backTo;
    /** The block each click left, in order, for the tool to hold against the input's "state". */
    private final JsonArray clicked = new JsonArray();
    /** When the click in progress began, and the step it waits on (see {@link #stuck}). */
    private long clickSince;
    private String clickWait;
    /** The game time when the current {@code ServerLevel.tick} call began. */
    private long headTime;
    private volatile int finished;

    RedstoneDiff(JsonObject machine) {
        this.machine = machine;
        JsonArray b = machine.getAsJsonArray("box");
        this.box = new int[6];
        for (int i = 0; i < 6; i++) box[i] = b.get(i).getAsInt();
        this.ticks = machine.get("ticks").getAsInt();
    }

    static void begin(RedstoneDiff diff) {
        active = diff;
    }

    static void end() {
        active = null;
    }

    /** Called at the head and the return of every {@code ServerLevel.tick}. */
    public static void level(ServerLevel level, boolean head) {
        RedstoneDiff d = active;
        if (d == null || level.dimension() != Level.OVERWORLD) return;
        if (head) {
            d.headTime = level.getGameTime();
            if (d.wantStart && !d.started) {
                d.snapshots.add(d.snapshot(level, 0));
                d.started = true;
            }
        } else if (d.started && level.getGameTime() != d.headTime) {
            d.snapshots.add(d.snapshot(level, d.finished + 1));
            d.finished++;
            d.stepIssued = false;
        }
    }

    /** One call per client frame: true once the machine's ticks are all stepped and snapshotted. */
    boolean drive(Minecraft mc) {
        if (!setup) {
            mc.player.connection.sendCommand("tick freeze");
            for (var line : machine.getAsJsonArray("setup")) mc.player.connection.sendCommand(line.getAsString());
            setup = true;
            setupAt = System.nanoTime();
            return false;
        }
        if (!wantStart) {
            wantStart = System.nanoTime() - setupAt > 1_000_000_000L;
            return false;
        }
        if (!started) return false;
        if (finished >= ticks) return true;
        if (!stepIssued) {
            // The commands scheduled for this tick, before the tick runs: the server takes them in order.
            JsonArray events = machine.has("events") && machine.getAsJsonObject("events").has(String.valueOf(finished))
                    ? machine.getAsJsonObject("events").getAsJsonArray(String.valueOf(finished)) : new JsonArray();
            while (eventIndex < events.size()) {
                var event = events.get(eventIndex);
                if (event.isJsonObject()) {
                    if (!click(mc, event.getAsJsonObject())) return false;
                } else {
                    mc.player.connection.sendCommand(event.getAsString());
                }
                eventIndex++;
            }
            // The tick's last teleport back is waited for too: the step runs with the player at the camera spot,
            // where the frame loop holds it again once no click is in progress.
            if (!back(mc)) return false;
            eventIndex = 0;
            stepIssued = true;
            mc.player.connection.sendCommand("tick step 1");
        }
        return false;
    }

    /**
     * A player's right-click on a lever or button (redstone_diff.py --build), over several frames: stand within
     * reach of it (where Horizon's player stands for the same click), use it with the empty main hand on the
     * server, stand back. Each teleport is waited for. The use is the server's
     * own ServerPlayerGameMode.useItemOn: a click packet from this client reached the server but changed
     * nothing. It skips the packet's reach and line-of-sight checks, which Horizon's click goes through.
     */
    private boolean click(Minecraft mc, JsonObject c) {
        mc.player.getAbilities().flying = true;  // creative: hold still where the teleports put it
        if (!back(mc)) return false;  // the previous click's teleport back
        JsonArray stand = c.getAsJsonArray("stand");
        if (!clickTeleported) {
            mc.player.connection.sendCommand("tp @s " + xyz(stand));
            clickTeleported = true;
            clickSince = System.nanoTime();
            clickWait = "the teleport to " + xyz(stand);
            return false;
        }
        if (!near(mc, stand)) return false;
        JsonArray u = c.getAsJsonArray("use");
        BlockPos pos = new BlockPos(u.get(0).getAsInt(), u.get(1).getAsInt(), u.get(2).getAsInt());
        if (!clickQueued) {
            // What the server runs for a right-click packet once its checks pass, on the server thread; the tick
            // step waits until it has run.
            clickQueued = true;
            clickDone = false;
            clickWait = "the click on " + pos.toShortString();
            var server = mc.getSingleplayerServer();
            server.execute(() -> {
                ServerPlayer p = server.getPlayerList().getPlayers().get(0);
                p.gameMode.useItemOn(p, p.level(), p.getMainHandItem(), InteractionHand.MAIN_HAND,
                        new BlockHitResult(Vec3.atCenterOf(pos), Direction.UP, pos, false));
                clicked.add(describe(p.level().getBlockState(pos)));
                clickDone = true;
            });
            return false;
        }
        if (!clickDone) return false;
        clickQueued = false;
        backTo = c.getAsJsonArray("back");
        mc.player.connection.sendCommand("tp @s " + xyz(backTo));
        clickTeleported = false;
        clickSince = System.nanoTime();
        clickWait = "the teleport back";
        return true;
    }

    /** The teleport back from a click has landed (or there was none). */
    private boolean back(Minecraft mc) {
        if (backTo != null) {
            if (!near(mc, backTo)) return false;
            backTo = null;
            clickWait = null;
        }
        return true;
    }

    /**
     * What a click has waited on for over 10 s, or null. A player pushed out of a block at its stand point never
     * gets near it; the bench reports this as a timeout instead of waiting for the script's.
     */
    String stuck() {
        return clickWait != null && System.nanoTime() - clickSince > 10_000_000_000L
                ? "tick " + finished + ": " + clickWait : null;
    }

    /** A click is in progress: the frame loop must not hold the player at the camera spot meanwhile. */
    boolean clicking() {
        return clickTeleported || clickQueued || backTo != null;
    }

    private static boolean near(Minecraft mc, JsonArray at) {
        return mc.player.position().distanceToSqr(at.get(0).getAsDouble(), at.get(1).getAsDouble(), at.get(2).getAsDouble()) < 0.0625;
    }

    private static String xyz(JsonArray a) {
        return a.get(0).getAsDouble() + " " + a.get(1).getAsDouble() + " " + a.get(2).getAsDouble();
    }

    JsonObject result() {
        JsonObject e = new JsonObject();
        e.addProperty("machine", machine.get("name").getAsString());
        e.add("snapshots", snapshots);
        e.add("clicked", clicked);
        return e;
    }

    private JsonObject snapshot(ServerLevel level, int tick) {
        JsonObject s = new JsonObject();
        s.addProperty("tick", tick);
        s.addProperty("game_time", level.getGameTime());
        List<String> blocks = new ArrayList<>();
        List<String> signals = new ArrayList<>();
        BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos();
        for (int x = box[0]; x <= box[3]; x++) {
            for (int y = box[1]; y <= box[4]; y++) {
                for (int z = box[2]; z <= box[5]; z++) {
                    at.set(x, y, z);
                    BlockState state = level.getBlockState(at);
                    if (!state.isAir()) blocks.add(x + " " + y + " " + z + " " + describe(state));
                    if (level.getBlockEntity(at) instanceof ComparatorBlockEntity comparator) {
                        signals.add(x + " " + y + " " + z + " " + comparator.getOutputSignal());
                    }
                }
            }
        }
        JsonArray list = new JsonArray();
        blocks.forEach(list::add);
        s.add("blocks", list);
        JsonArray outputs = new JsonArray();
        signals.forEach(outputs::add);
        s.add("signals", outputs);
        JsonArray entities = new JsonArray();
        AABB area = new AABB(box[0], box[1], box[2], box[3] + 1, box[4] + 1, box[5] + 1).inflate(1.0);
        List<String> found = new ArrayList<>();
        for (Entity entity : level.getEntities((Entity) null, area, e -> true)) {
            var m = entity.getDeltaMovement();
            found.add(String.format(java.util.Locale.ROOT, "%s %.4f %.4f %.4f v %.4f %.4f %.4f ground=%b age=%d",
                net.minecraft.core.registries.BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()),
                entity.getX(), entity.getY(), entity.getZ(), m.x, m.y, m.z, entity.onGround(), entity.tickCount));
        }
        found.sort(null);
        found.forEach(entities::add);
        s.add("entities", entities);
        return s;
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static String describe(BlockState state) {
        StringBuilder out = new StringBuilder(net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString());
        List<String> props = new ArrayList<>();
        for (Property property : state.getProperties()) {
            props.add(property.getName() + "=" + property.getName(state.getValue(property)));
        }
        if (!props.isEmpty()) {
            props.sort(null);
            out.append('[').append(String.join(",", props)).append(']');
        }
        return out.toString();
    }
}
