package dev.horizonlab.parity;

import com.google.gson.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.Minecraft;
import net.minecraft.client.multiplayer.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.PacketProcessor;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.syncher.*;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.level.Level;
import net.minecraft.world.phys.*;

/**
 * Where vanilla seats a display on each vehicle (Entity.positionRider), and how a display eases to the moves it
 * is sent: the client's own handleMoveEntity, then commonTick, then rideTick if it rides, as ClientLevel calls
 * them. Only the level, empty, and the packet thread are stand-ins.
 */
public final class VanillaDisplayMotionOracle {
    static class Empty extends VanillaBoatRiderOracle.Lvl {
        @Override public boolean noCollision(Entity entity, AABB box) { return true; }
    }

    static Entity create(Empty level, String type) {
        Entity entity = BuiltInRegistries.ENTITY_TYPE.getValue(Identifier.parse(type))
            .create(level, new EntitySpawnRequest(EntitySpawnReason.LOAD, true));
        entity.setPos(1.5, 64.0, 2.5);
        entity.syncPacketPositionCodec(1.5, 64.0, 2.5);
        return entity;
    }

    /** As ClientPacketListener.handleSetEntityData does: onSyncedDataUpdated runs for every value sent. */
    @SuppressWarnings("unchecked")
    static <T> void data(Entity entity, Class<?> owner, String accessor, T value) throws Exception {
        var key = (EntityDataAccessor<T>) VanillaBoatRiderOracle.field(owner, accessor).get(null);
        entity.getEntityData().assignValues(List.of(SynchedEntityData.DataValue.create(key, value)));
    }

    static JsonArray bits(Vec3 at) {
        JsonArray out = new JsonArray();
        for (double v : new double[]{at.x, at.y, at.z}) out.add(String.format("%016x", Double.doubleToRawLongBits(v)));
        return out;
    }

    static JsonObject seat(Empty level, JsonObject c) throws Exception {
        Entity vehicle = create(level, c.get("vehicle").getAsString());
        if (c.has("height")) data(vehicle, Interaction.class, "DATA_HEIGHT_ID", c.get("height").getAsFloat());
        if (vehicle instanceof ArmorStand stand) {
            data(stand, ArmorStand.class, "DATA_CLIENT_FLAGS", c.get("flags").getAsByte());
            stand.getAttribute(Attributes.SCALE).setBaseValue(c.get("scale").getAsDouble());
            stand.refreshDimensions();
        }
        Entity rider = create(level, "minecraft:item_display");
        if (!rider.startRiding(vehicle, true, false)) throw new AssertionError(c);
        vehicle.positionRider(rider);
        JsonObject row = new JsonObject();
        row.add("name", c.get("name"));
        row.add("position", bits(rider.position()));
        return row;
    }

    /** move: [tick, [x, y, z] in 1/4096 of a block or null, [packed yaw, packed pitch] or null]. */
    static ClientboundMoveEntityPacket packet(int id, JsonArray move) {
        byte yaw = 0, pitch = 0;
        if (!move.get(2).isJsonNull()) {
            yaw = move.get(2).getAsJsonArray().get(0).getAsByte();
            pitch = move.get(2).getAsJsonArray().get(1).getAsByte();
        }
        if (move.get(1).isJsonNull()) return new ClientboundMoveEntityPacket.Rot(id, yaw, pitch, false);
        JsonArray by = move.get(1).getAsJsonArray();
        VecDelta delta = new VecDelta.Linear(by.get(0).getAsShort(), by.get(1).getAsShort(), by.get(2).getAsShort());
        return move.get(2).isJsonNull() ? new ClientboundMoveEntityPacket.Pos(id, delta, false)
            : new ClientboundMoveEntityPacket.PosRot(id, delta, yaw, pitch, false);
    }

    static JsonObject move(Empty level, JsonObject c) throws Exception {
        Entity display = create(level, "minecraft:item_display");
        data(display, Display.class, "DATA_POS_ROT_INTERPOLATION_DURATION_ID", c.get("duration").getAsInt());
        boolean rides = c.get("rides").getAsBoolean();
        if (rides && !display.startRiding(create(level, "minecraft:armor_stand"), true, false)) throw new AssertionError(c);
        var packets = VanillaBoatRiderOracle.make(VanillaBoatRiderOracle.PacketLevel.class);
        packets.byId = Map.of(display.getId(), display);
        Minecraft client = VanillaBoatRiderOracle.make(Minecraft.class);
        VanillaBoatRiderOracle.field(Minecraft.class, "packetProcessor").set(client, new PacketProcessor(Thread.currentThread()));
        var sink = VanillaBoatRiderOracle.make(VanillaBoatRiderOracle.Sink.class);
        VanillaBoatRiderOracle.field(ClientCommonPacketListenerImpl.class, "minecraft").set(sink, client);
        VanillaBoatRiderOracle.field(ClientPacketListener.class, "level").set(sink, packets);
        JsonArray ticks = new JsonArray();
        for (int tick = 0; tick < c.get("ticks").getAsInt(); tick++) {
            for (var move : c.getAsJsonArray("moves"))
                if (move.getAsJsonArray().get(0).getAsInt() == tick)
                    packet(display.getId(), move.getAsJsonArray()).handle(sink);
            display.commonTick();
            if (rides) display.rideTick();
            JsonObject row = new JsonObject();
            row.addProperty("yaw", String.format("%08x", Float.floatToRawIntBits(display.getYRot())));
            row.addProperty("pitch", String.format("%08x", Float.floatToRawIntBits(display.getXRot())));
            row.add("position", bits(display.position()));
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
        JsonObject inputs = JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonObject();
        JsonObject out = new JsonObject();
        JsonArray seats = new JsonArray(), moves = new JsonArray();
        for (var c : inputs.getAsJsonArray("seats")) seats.add(seat(level, c.getAsJsonObject()));
        for (var c : inputs.getAsJsonArray("moves")) moves.add(move(level, c.getAsJsonObject()));
        out.add("seats", seats);
        out.add("moves", moves);
        Files.writeString(Path.of(args[1]), out.toString());
    }
}
