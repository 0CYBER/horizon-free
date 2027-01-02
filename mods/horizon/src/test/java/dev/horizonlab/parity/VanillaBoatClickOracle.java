package dev.horizonlab.parity;

import java.util.*;
import java.util.function.Predicate;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.player.RemotePlayer;
import net.minecraft.core.component.DataComponentMap;
import net.minecraft.world.*;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.animal.cow.Cow;
import net.minecraft.world.entity.animal.nautilus.Nautilus;
import net.minecraft.world.entity.decoration.Mannequin;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.entity.vehicle.boat.*;
import net.minecraft.world.item.*;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;

/** A client's `AbstractBoat.interact`, `AbstractChestBoat.interact` and, for a cow and a mannequin, `Mob.interact` and `Entity.interact`; who holds the lead, what hangs on the entity and a boat's room are fixture boundaries. */
public final class VanillaBoatClickOracle {
    static World world;
    static boolean sneaking, room, others;
    static Entity holder;
    static Tied tied;

    static class World extends ClientLevel {
        World() { super(null, null, null, null, 0, 0, null, 0); }
        @Override public <T extends Entity> List<T> getEntities(EntityTypeTest<Entity, T> type, AABB box, Predicate<? super T> filter) {
            var found = new ArrayList<T>();
            var entity = others ? type.tryCast(tied) : null;
            if (entity != null && filter.test(entity)) found.add(entity);
            return found;
        }
    }
    static class Actor extends LocalPlayer {
        ItemStack held;
        Actor() { super(null, null, null, null, null, null, false, null, null); }
        @Override public Level level() { return world; }
        @Override public ItemStack getItemInHand(InteractionHand hand) { return held; }
        @Override public boolean isSecondaryUseActive() { return sneaking; }
    }
    static class Led extends Cow {
        Led() { super(null, null); }
        @Override public Level level() { return world; }
        @Override public Vec3 position() { return Vec3.ZERO; }
        @Override public boolean isAlive() { return true; }
        @Override public int getAge() { return 0; }
        @Override public Entity getLeashHolder() { return holder; }
        @Override public boolean isLeashed() { return holder != null; }
        @Override public void dropLeash() {}
        @Override protected boolean canShearEquipment(Player player) { return false; }
    }
    /** No `Leashable`, so it has no lead of its own to answer for. */
    static class Npc extends Mannequin {
        Npc() { super(null, null); }
        @Override public Level level() { return world; }
        @Override public Vec3 position() { return Vec3.ZERO; }
        @Override public boolean isAlive() { return true; }
    }
    /** Another boat, on a lead that the clicked one holds. */
    static class Tied extends Boat {
        Entity to;
        Tied() { super(null, null, null); }
        @Override public Entity getLeashHolder() { return to; }
        @Override public void dropLeash() {}
    }
    static class Plain extends Boat {
        Plain() { super(null, null, null); }
        @Override public Level level() { return world; }
        @Override public Vec3 position() { return Vec3.ZERO; }
        @Override protected boolean canAddPassenger(Entity passenger) { return room; }
        @Override public Entity getLeashHolder() { return holder; }
        @Override public boolean isLeashed() { return holder != null; }
        @Override public void dropLeash() {}
    }
    static class Chest extends ChestBoat {
        Chest() { super(null, null, null); }
        @Override public Level level() { return world; }
        @Override public Vec3 position() { return Vec3.ZERO; }
        @Override protected boolean canAddPassenger(Entity passenger) { return room; }
        @Override public Entity getLeashHolder() { return holder; }
        @Override public boolean isLeashed() { return holder != null; }
        @Override public void dropLeash() {}
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion(); net.minecraft.server.Bootstrap.bootStrap();
        var u = Class.forName("sun.misc.Unsafe"); var f = u.getDeclaredField("theUnsafe"); f.setAccessible(true);
        var unsafe = f.get(null); var allocate = u.getMethod("allocateInstance", Class.class);
        var items = List.of(Items.LEAD, Items.SHEARS, Items.STICK);
        for (var item : items) item.builtInRegistryHolder().bindComponents(DataComponentMap.EMPTY);
        world = (World) allocate.invoke(unsafe, World.class);
        var side = Level.class.getDeclaredField("isClientSide"); side.setAccessible(true); side.set(world, true);
        var spin = AbstractBoat.class.getDeclaredField("outOfControlTicks"); spin.setAccessible(true);
        var actor = (Actor) allocate.invoke(unsafe, Actor.class);
        tied = (Tied) allocate.invoke(unsafe, Tied.class);
        var holders = new LinkedHashMap<String, Entity>();
        holders.put("none", null);
        holders.put("self", actor);
        holders.put("player", (Player) allocate.invoke(unsafe, RemotePlayer.class));
        holders.put("mob", (Nautilus) allocate.invoke(unsafe, Nautilus.class));
        boolean[] flags = {false, true};
        try (var out = new java.io.PrintWriter(java.nio.file.Files.newBufferedWriter(java.nio.file.Path.of(args[1])))) {
            for (boolean chest : flags) for (var item : items) for (var held : holders.entrySet())
            for (boolean holds : flags) for (boolean shift : flags) for (boolean spinning : flags) for (boolean space : flags) {
                var boat = (AbstractBoat) allocate.invoke(unsafe, chest ? Chest.class : Plain.class);
                holder = held.getValue(); others = holds; sneaking = shift; room = space;
                tied.to = boat;
                boat.setBoundingBox(new AABB(0, 0, 0, 1, 1, 1));
                spin.setFloat(boat, spinning ? 60 : 59);
                actor.held = new ItemStack(item, 2);
                var result = boat.interact(actor, InteractionHand.MAIN_HAND, Vec3.ZERO);
                out.println((chest ? "chest_boat" : "boat")+" "+item+" holder="+held.getKey()+" holds="+holds+" sneaking="+shift
                    +" spinning="+spinning+" room="+space+" => "+answer(result));
            }
            for (var item : items) for (var held : holders.entrySet()) for (boolean holds : flags) for (boolean shift : flags) {
                var cow = (Led) allocate.invoke(unsafe, Led.class);
                holder = held.getValue(); others = holds; sneaking = shift;
                tied.to = cow;
                cow.setBoundingBox(new AABB(0, 0, 0, 1, 1, 1));
                actor.held = new ItemStack(item, 2);
                var result = cow.interact(actor, InteractionHand.MAIN_HAND, Vec3.ZERO);
                out.println("cow "+item+" holder="+held.getKey()+" holds="+holds+" sneaking="+shift+" => "+answer(result));
            }
            for (var item : items) for (boolean holds : flags) for (boolean shift : flags) {
                var npc = (Npc) allocate.invoke(unsafe, Npc.class);
                others = holds; sneaking = shift;
                tied.to = npc;
                npc.setBoundingBox(new AABB(0, 0, 0, 1, 1, 1));
                actor.held = new ItemStack(item, 2);
                var result = npc.interact(actor, InteractionHand.MAIN_HAND, Vec3.ZERO);
                out.println("mannequin "+item+" holder=none holds="+holds+" sneaking="+shift+" => "+answer(result));
            }
        }
        System.exit(0);
    }
    /** `Minecraft.startUseItem`: a `Success` ends the click, and only a predicted one swings; anything else goes on. */
    static String answer(InteractionResult result) {
        return !(result instanceof InteractionResult.Success success) ? "PASS"
            : success.swingSource() == InteractionResult.SwingSource.PREDICTED ? "SUCCESS" : "CONSUME";
    }
}
