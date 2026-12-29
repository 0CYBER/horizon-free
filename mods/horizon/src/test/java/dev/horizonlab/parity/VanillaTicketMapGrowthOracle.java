package dev.horizonlab.parity;

import com.google.gson.JsonParser;
import it.unimi.dsi.fastutil.longs.Long2IntOpenHashMap;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Objects;
import net.minecraft.SharedConstants;
import net.minecraft.core.SectionPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.level.ChunkHolder;
import net.minecraft.server.level.DistanceManager;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.TicketStorage;

/**
 * The slots of {@code PlayerTicketTracker.toUpdateFromLevel} as players move. Each input line is a level: for each
 * tick the chunk each player is in, or null while not in the level. Joining, moving and leaving are
 * {@code ChunkMap}'s {@code addPlayer} and {@code removePlayer} calls, and each tick ends with the tracker's
 * {@code runAllUpdates}.
 */
public final class VanillaTicketMapGrowthOracle {
    private static final class Manager extends DistanceManager {
        Manager() {
            super(new TicketStorage(), Runnable::run, Runnable::run);
        }

        @Override
        protected boolean isChunkToRemove(final long node) {
            return false;
        }

        @Override
        protected ChunkHolder getChunk(final long node) {
            return null;
        }

        @Override
        protected ChunkHolder updateChunkScheduling(final long node, final int level, final ChunkHolder chunk, final int oldLevel) {
            return chunk;
        }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var theUnsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
        theUnsafe.setAccessible(true);
        var unsafe = theUnsafe.get(null);
        // Only put in the manager's per-chunk sets.
        var id = Entity.class.getDeclaredField("id");
        id.setAccessible(true);
        var allocate = unsafe.getClass().getMethod("allocateInstance", Class.class);
        var players = new ServerPlayer[8];
        for (int i = 0; i < players.length; i++) {
            players[i] = (ServerPlayer) allocate.invoke(unsafe, ServerPlayer.class);
            id.setInt(players[i], i + 1);
        }
        var tracker = DistanceManager.class.getDeclaredField("playerTicketManager");
        tracker.setAccessible(true);
        var update = tracker.getType().getDeclaredMethod("runAllUpdates");
        update.setAccessible(true);
        var map = tracker.getType().getDeclaredField("toUpdateFromLevel");
        map.setAccessible(true);
        var slots = Long2IntOpenHashMap.class.getDeclaredField("n");
        slots.setAccessible(true);
        var rows = new ArrayList<String>();
        for (String line : Files.readAllLines(Path.of(args[0]))) {
            var manager = new Manager();
            var at = new SectionPos[players.length];
            for (var tick : JsonParser.parseString(line).getAsJsonArray()) {
                int i = 0;
                for (var element : tick.getAsJsonArray()) {
                    SectionPos to = null;
                    if (!element.isJsonNull()) {
                        var chunk = element.getAsJsonArray();
                        to = SectionPos.of(chunk.get(0).getAsInt(), 4, chunk.get(1).getAsInt());
                    }
                    if (!Objects.equals(at[i], to)) {
                        if (at[i] != null) {
                            manager.removePlayer(at[i], players[i]);
                        }
                        if (to != null) {
                            manager.addPlayer(to, players[i]);
                        }
                        at[i] = to;
                    }
                    i++;
                }
                update.invoke(tracker.get(manager));
                rows.add(Integer.toString(slots.getInt(map.get(tracker.get(manager)))));
            }
        }
        Files.write(Path.of(args[1]), rows);
    }
}
