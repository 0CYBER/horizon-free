package dev.horizonlab.parity;

import com.google.gson.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.PacketProcessor;
import net.minecraft.network.protocol.game.*;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.decoration.Mannequin;
import net.minecraft.world.level.Level;
import net.minecraft.world.phys.*;

/**
 * How a mannequin turns on the client: the turns and moves a server sends go through the client's own packet
 * handlers, then the mannequin runs commonTick and tick, as ClientLevel.tickNonPassenger calls them. Only the
 * level, empty, and the packet thread are stand-ins.
 */
public final class VanillaMannequinTurnOracle {
    static class Empty extends VanillaBoatRiderOracle.Lvl {
        @Override public boolean noCollision(Entity entity, AABB box) { return true; }
        @Override public int getMinY() { return -64; }
    }

    /** The empty level has no chunks to find a fluid or a neighbour in. */
    static final class Alone extends Mannequin {
        @SuppressWarnings("unchecked")
        Alone(EntityType<?> type, Level level) { super((EntityType<Mannequin>) type, level); }
        @Override protected boolean updateFluidInteraction() { return false; }
        @Override protected void pushEntities() {}
    }

    /** move: [tick, [x, y, z] in 1/4096 of a block or null, [packed yaw, packed pitch] or null, packed head yaw or null]. */
    static void send(ClientPacketListener sink, Entity to, JsonArray move) {
        if (!move.get(1).isJsonNull() || !move.get(2).isJsonNull())
            VanillaDisplayMotionOracle.packet(to.getId(), move).handle(sink);
        if (!move.get(3).isJsonNull()) new ClientboundRotateHeadPacket(to, move.get(3).getAsByte()).handle(sink);
    }

    static String bits(float value) { return String.format("%08x", Float.floatToRawIntBits(value)); }

    static JsonObject turn(Empty level, JsonObject c) throws Exception {
        var type = BuiltInRegistries.ENTITY_TYPE.getValue(Identifier.parse("minecraft:mannequin"));
        var mannequin = new Alone(type, level);
        byte yaw = c.get("yaw").getAsByte();
        mannequin.recreateFromPacket(new ClientboundAddEntityPacket(2, new UUID(0, 2), 1.5, 64.0, 2.5, 0,
            yaw * 360 / 256.0F, type, 0, Vec3.ZERO, yaw * 360 / 256.0F));
        var packets = VanillaBoatRiderOracle.make(VanillaBoatRiderOracle.PacketLevel.class);
        packets.byId = Map.of(mannequin.getId(), mannequin);
        Minecraft client = VanillaBoatRiderOracle.make(Minecraft.class);
        VanillaBoatRiderOracle.field(Minecraft.class, "packetProcessor").set(client, new PacketProcessor(Thread.currentThread()));
        var sink = VanillaBoatRiderOracle.make(VanillaBoatRiderOracle.Sink.class);
        VanillaBoatRiderOracle.field(ClientCommonPacketListenerImpl.class, "minecraft").set(sink, client);
        VanillaBoatRiderOracle.field(ClientPacketListener.class, "level").set(sink, packets);
        JsonArray ticks = new JsonArray();
        for (int tick = 0; tick < c.get("ticks").getAsInt(); tick++) {
            for (var move : c.getAsJsonArray("moves"))
                if (move.getAsJsonArray().get(0).getAsInt() == tick) send(sink, mannequin, move.getAsJsonArray());
            mannequin.commonTick();
            mannequin.tick();
            JsonArray row = new JsonArray();
            for (float v : new float[]{mannequin.getYRot(), mannequin.getYHeadRot(), mannequin.yBodyRot}) row.add(bits(v));
            ticks.add(row);
        }
        JsonObject row = new JsonObject();
        row.add("name", c.get("name"));
        row.add("ticks", ticks);
        return row;
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        VanillaVehicleContainerOracle.reflect();
        Empty level = VanillaBoatRiderOracle.make(Empty.class);
        VanillaBoatRiderOracle.field(Level.class, "registryAccess").set(level, ParityData.access);
        JsonArray out = new JsonArray();
        for (var c : JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonArray()) out.add(turn(level, c.getAsJsonObject()));
        Files.writeString(Path.of(args[1]), out.toString());
    }
}
