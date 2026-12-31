package dev.horizonlab.parity;

import java.util.*;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.core.Holder;
import net.minecraft.core.component.DataComponentMap;
import net.minecraft.tags.*;
import net.minecraft.world.*;
import net.minecraft.world.entity.ai.attributes.Attribute;
import net.minecraft.world.entity.animal.nautilus.*;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.level.Level;

/** A client's `AbstractNautilus.mobInteract` for offered items; the nautilus's state and what a click changes are fixture boundaries. */
public final class VanillaNautilusFeedOracle {
    static World world;
    static boolean tamed, young, locked, hurt, sneaking;

    static class World extends ClientLevel {
        World() { super(null, null, null, null, 0, 0, null, 0); }
    }
    static class Actor extends LocalPlayer {
        ItemStack held;
        Actor() { super(null, null, null, null, null, null, false, null, null); }
        @Override public Level level() { return world; }
        @Override public ItemStack getItemInHand(InteractionHand hand) { return held; }
        @Override public boolean isSecondaryUseActive() { return sneaking; }
    }
    static class Living extends Nautilus {
        Living() { super(null, null); }
        @Override public Level level() { return world; }
        @Override public boolean isTame() { return tamed; }
        @Override public int getAge() { return young ? -1 : 1; }
        @Override public boolean isAgeLocked() { return locked; }
        @Override public float getHealth() { return hurt ? 5 : 15; }
        @Override public double getAttributeValue(Holder<Attribute> attribute) { return 15; }
        @Override public void setHealth(float health) {}
        @Override public void ageUp(int seconds, boolean forced) {}
        @Override public void openCustomInventoryScreen(Player player) {}
        @Override protected void doPlayerRide(Player player) {}
        @Override protected void usePlayerItem(Player player, InteractionHand hand, ItemStack stack) {}
        @Override protected void playEatingSound() {}
    }
    static class Zombie extends ZombieNautilus {
        Zombie() { super(null, null); }
        @Override public Level level() { return world; }
        @Override public boolean isTame() { return tamed; }
        @Override public int getAge() { return young ? -1 : 1; }
        @Override public boolean isAgeLocked() { return locked; }
        @Override public float getHealth() { return hurt ? 5 : 15; }
        @Override public double getAttributeValue(Holder<Attribute> attribute) { return 15; }
        @Override public void setHealth(float health) {}
        @Override public void openCustomInventoryScreen(Player player) {}
        @Override protected void doPlayerRide(Player player) {}
        @Override protected void usePlayerItem(Player player, InteractionHand hand, ItemStack stack) {}
        @Override protected void playEatingSound() {}
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion(); net.minecraft.server.Bootstrap.bootStrap();
        var u = Class.forName("sun.misc.Unsafe"); var f = u.getDeclaredField("theUnsafe"); f.setAccessible(true);
        var unsafe = f.get(null); var allocate = u.getMethod("allocateInstance", Class.class);
        var bindTags = Holder.Reference.class.getDeclaredMethod("bindTags", Collection.class);
        bindTags.setAccessible(true);
        var items = new LinkedHashMap<Item, List<TagKey<Item>>>();
        items.put(Items.PUFFERFISH, List.of(ItemTags.NAUTILUS_FOOD, ItemTags.NAUTILUS_TAMING_ITEMS));
        items.put(Items.COD, List.of(ItemTags.NAUTILUS_FOOD));
        items.put(Items.STICK, List.of());
        for (var item : items.entrySet()) {
            item.getKey().builtInRegistryHolder().bindComponents(DataComponentMap.EMPTY);
            bindTags.invoke(item.getKey().builtInRegistryHolder(), item.getValue());
        }
        world = (World) allocate.invoke(unsafe, World.class);
        var side = Level.class.getDeclaredField("isClientSide"); side.setAccessible(true); side.set(world, true);
        var actor = (Actor) allocate.invoke(unsafe, Actor.class);
        boolean[] flags = {false, true};
        try (var out = new java.io.PrintWriter(java.nio.file.Files.newBufferedWriter(java.nio.file.Path.of(args[1])))) {
            for (boolean zombie : flags) for (var item : items.keySet()) for (boolean baby : flags)
            for (boolean lock : flags) for (boolean owned : flags) for (boolean wounded : flags) for (boolean shift : flags) {
                if (zombie && baby) continue; // ZombieNautilus.canBeABaby is false
                young = baby; locked = lock; tamed = owned; hurt = wounded; sneaking = shift;
                var mob = (AbstractNautilus) allocate.invoke(unsafe, zombie ? Zombie.class : Living.class);
                actor.held = new ItemStack(item, 2);
                var result = mob.mobInteract(actor, InteractionHand.MAIN_HAND);
                boolean food = mob.isFood(actor.held);
                out.println((zombie ? "zombie_nautilus" : "nautilus")+" "+item+" baby="+baby+" locked="+lock+" tame="+owned
                    +" hurt="+wounded+" sneaking="+shift+" => food="+food+" answer="+(food ? answer(result) : "-"));
            }
        }
        System.exit(0);
    }
    static String answer(InteractionResult result) {
        return result == InteractionResult.SUCCESS ? "SUCCESS" : result == InteractionResult.CONSUME ? "CONSUME"
            : result == InteractionResult.PASS ? "PASS" : result.toString();
    }
}
