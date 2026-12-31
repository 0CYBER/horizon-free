package dev.horizonlab.parity;

import com.google.gson.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.Minecraft;
import com.mojang.blaze3d.vertex.PoseStack;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.renderer.SubmitNodeCollector;
import net.minecraft.client.renderer.entity.DisplayRenderer;
import net.minecraft.client.renderer.entity.state.DisplayEntityRenderState;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.PacketProcessor;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.syncher.*;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.decoration.ArmorStand;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.phys.*;
import org.joml.Vector3f;

/**
 * Where vanilla seats a display on each vehicle (Entity.positionRider), and how a display eases to the moves it
 * is sent: the client's own handleMoveEntity, then commonTick, then rideTick if it rides, as ClientLevel calls
 * them. Then what each frame shows of a display that is sent metadata: DisplayRenderer.submit decides whether and
 * under which pose. Only the level, empty, the packet thread and the model, a cube, are stand-ins.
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

    static final class Shown extends DisplayEntityRenderState {
        String show;
        @Override public boolean hasSubState() { return show != null; }
    }

    /** DisplayRenderer up to submitInner, where the model would go: the box of its cube under that pose. */
    static class Cube extends DisplayRenderer<Display, Object, Shown> {
        JsonElement drawn;
        Cube() { super(null); }
        @Override public Shown createRenderState() { return new Shown(); }
        @Override protected void submitInner(Shown state, PoseStack pose, SubmitNodeCollector out, int light, float progress) {
            // A block's model spans its block; an item's is centred.
            float from = state.show.startsWith("item") ? -0.5F : 0.0F;
            Vector3f lo = new Vector3f(Float.POSITIVE_INFINITY), hi = new Vector3f(Float.NEGATIVE_INFINITY);
            for (int i = 0; i < 8; i++) {
                Vector3f at = pose.last().pose().transformPosition(from + (i & 1), from + (i >> 1 & 1), from + (i >> 2), new Vector3f());
                lo.min(at);
                hi.max(at);
            }
            JsonArray box = new JsonArray();
            for (float v : new float[]{lo.x, lo.y, lo.z, hi.x, hi.y, hi.z}) box.add(v);
            JsonObject row = new JsonObject();
            row.addProperty("show", state.show);
            row.add("box", box);
            drawn = row;
        }
    }

    static JsonElement frame(Cube renderer, Display display) {
        Shown state = new Shown();
        // DisplayRenderer.extractRenderState and its subclasses', without the camera and the model.
        state.renderState = display.renderState();
        state.interpolationProgress = display.calculateInterpolationProgress(0.5F);
        if (display instanceof Display.BlockDisplay block && block.blockRenderState() != null
                && !block.blockRenderState().blockState().isAir())
            state.show = "block " + BuiltInRegistries.BLOCK.getKey(block.blockRenderState().blockState().getBlock());
        if (display instanceof Display.ItemDisplay item && item.itemRenderState() != null
                && !item.itemRenderState().itemStack().isEmpty())
            state.show = "item " + BuiltInRegistries.ITEM.getKey(item.itemRenderState().itemStack().getItem());
        renderer.drawn = JsonNull.INSTANCE;
        renderer.submit(state, new PoseStack(), null, null);
        return renderer.drawn;
    }

    static JsonObject frames(Empty level, JsonObject c) throws Exception {
        boolean block = c.get("kind").getAsString().equals("block");
        var display = (Display) create(level, block ? "minecraft:block_display" : "minecraft:item_display");
        Cube renderer = VanillaBoatRiderOracle.make(Cube.class);
        JsonArray frames = new JsonArray();
        for (int tick = 0; tick < c.get("ticks").getAsInt(); tick++) {
            for (var sent : c.getAsJsonArray("sent"))
                if (sent.getAsJsonArray().get(0).getAsInt() == tick)
                    display.getEntityData().assignValues(metadata(sent.getAsJsonArray().get(1).getAsJsonObject(), block));
            frames.add(frame(renderer, display));
            display.commonTick();
            display.tick();
            frames.add(frame(renderer, display));
        }
        JsonObject row = new JsonObject();
        row.add("name", c.get("name"));
        row.add("frames", frames);
        return row;
    }

    @SuppressWarnings("unchecked")
    static <T> void value(List<SynchedEntityData.DataValue<?>> out, Class<?> owner, String accessor, T value) throws Exception {
        out.add(SynchedEntityData.DataValue.create(
            (EntityDataAccessor<T>) VanillaBoatRiderOracle.field(owner, accessor).get(null), value));
    }

    static List<SynchedEntityData.DataValue<?>> metadata(JsonObject sent, boolean block) throws Exception {
        var out = new ArrayList<SynchedEntityData.DataValue<?>>();
        if (sent.has("delay")) value(out, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID", sent.get("delay").getAsInt());
        if (sent.has("duration")) value(out, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID", sent.get("duration").getAsInt());
        for (String part : new String[]{"translation", "scale"}) {
            if (!sent.has(part)) continue;
            JsonArray v = sent.getAsJsonArray(part);
            value(out, Display.class, "DATA_" + part.toUpperCase(Locale.ROOT) + "_ID",
                (org.joml.Vector3fc) new Vector3f(v.get(0).getAsFloat(), v.get(1).getAsFloat(), v.get(2).getAsFloat()));
        }
        if (sent.has("show")) {
            boolean first = sent.get("show").getAsInt() == 0;
            if (block) value(out, Display.BlockDisplay.class, "DATA_BLOCK_STATE_ID", (first ? Blocks.STONE : Blocks.GOLD_BLOCK).defaultBlockState());
            else value(out, Display.ItemDisplay.class, "DATA_ITEM_STACK_ID", new ItemStack(first ? Items.STONE : Items.GOLD_BLOCK));
        }
        return out;
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        VanillaVehicleContainerOracle.reflect();
        Empty level = VanillaBoatRiderOracle.make(Empty.class);
        VanillaBoatRiderOracle.field(Level.class, "registryAccess").set(level, ParityData.access);
        JsonObject inputs = JsonParser.parseString(Files.readString(Path.of(args[0]))).getAsJsonObject();
        JsonObject out = new JsonObject();
        JsonArray seats = new JsonArray(), moves = new JsonArray(), frames = new JsonArray();
        for (var c : inputs.getAsJsonArray("seats")) seats.add(seat(level, c.getAsJsonObject()));
        for (var c : inputs.getAsJsonArray("moves")) moves.add(move(level, c.getAsJsonObject()));
        for (var c : inputs.getAsJsonArray("frames")) frames.add(frames(level, c.getAsJsonObject()));
        out.add("seats", seats);
        out.add("moves", moves);
        out.add("frames", frames);
        Files.writeString(Path.of(args[1]), out.toString());
    }
}
