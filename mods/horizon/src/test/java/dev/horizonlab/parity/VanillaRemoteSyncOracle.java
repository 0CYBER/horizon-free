package dev.horizonlab.parity;

import com.google.gson.GsonBuilder;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import net.minecraft.client.Minecraft;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.screens.PauseScreen;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.CreativeModeInventoryScreen;
import net.minecraft.client.gui.screens.inventory.InventoryScreen;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.multiplayer.ClientPacketListener;
import net.minecraft.client.multiplayer.ClientRecipeContainer;
import net.minecraft.client.multiplayer.MultiPlayerGameMode;
import net.minecraft.client.multiplayer.prediction.BlockStatePredictionHandler;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.tutorial.Tutorial;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.ServerboundContainerClosePacket;
import net.minecraft.network.protocol.game.ServerboundPlayerActionPacket;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityEquipment;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.inventory.MerchantMenu;
import net.minecraft.world.inventory.SmithingMenu;
import net.minecraft.world.inventory.StonecutterMenu;
import net.minecraft.world.item.BucketItem;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.SelectableRecipe;
import net.minecraft.world.item.crafting.StonecutterRecipe;
import net.minecraft.world.item.crafting.display.SlotDisplay;
import net.minecraft.world.item.trading.ItemCost;
import net.minecraft.world.item.trading.MerchantOffer;
import net.minecraft.world.item.trading.MerchantOffers;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.border.WorldBorder;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/** A connected client's menu, mining and removal decisions, before replies arrive. The shells
 * omit rendering, block destruction itself and screen transitions; the packet sink records
 * the shipped onClose/startDestroyBlock/stopDestroyBlock calls. */
public final class VanillaRemoteSyncOracle {
    static Field field(Class<?> type, String name) throws Exception {
        Field f = type.getDeclaredField(name);
        f.setAccessible(true);
        return f;
    }

    static <T> T make(Class<T> type) throws Exception {
        var u = Class.forName("sun.misc.Unsafe");
        return type.cast(u.getMethod("allocateInstance", Class.class).invoke(field(u, "theUnsafe").get(null), type));
    }

    static final class Sink extends ClientPacketListener {
        List<Integer> closes;
        List<List<Integer>> actions;
        Sink() { super(null, null, null); }
        @Override public void send(Packet<?> packet) {
            if (packet instanceof ServerboundContainerClosePacket c) closes.add(c.getContainerId());
            else if (packet instanceof ServerboundPlayerActionPacket p) actions.add(List.of(p.getAction().ordinal(), p.getPos().getX()));
            else throw new AssertionError(packet);
        }
        List<List<Integer>> drain() {
            var sent = actions;
            actions = new ArrayList<>();
            return sent;
        }
    }

    static final class Window extends Gui {
        Window() { super(null, null, null); }
        @Override public void setScreen(Screen screen) {}
    }

    static final class Client extends ClientLevel {
        Client() { super(null, null, null, null, 0, 0, null, 0); }
        @Override public boolean isClientSide() { return true; }
        @Override public WorldBorder getWorldBorder() { return border; }
        WorldBorder border;
        boolean broken;
        @Override public BlockState getBlockState(BlockPos pos) {
            if (pos.getX() == 0) return Blocks.STONE.defaultBlockState();
            return (broken ? Blocks.AIR : Blocks.TORCH).defaultBlockState();
        }
        @Override public void destroyBlockProgress(int id, BlockPos pos, int progress) {}
        @Override public void addBreakingBlockEffects(BlockPos pos, Direction dir, boolean start) {}
    }

    static final class Player extends LocalPlayer {
        ItemStack held;
        Player() { super(null, null, null, null, null, null, false, null, null); }
        @Override public ItemStack getMainHandItem() { return held; }
        @Override public ItemStack getItemBySlot(EquipmentSlot slot) {
            return slot == EquipmentSlot.MAINHAND ? held : ItemStack.EMPTY;
        }
        @Override public float getDestroySpeed(BlockState state) { return 1; }
        @Override public boolean hasCorrectToolForDrops(BlockState state) { return true; }
        @Override public void clientSideCloseContainer() {}
        @Override public void remove(Entity.RemovalReason reason) { removed = reason; }
        Entity.RemovalReason removed;
        void die() { tickDeath(); }
    }

    static String item(ItemStack stack) {
        return stack.isEmpty() ? null : BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
    }

    static Object menus(Player p, Inventory inventory) {
        var smith = new SmithingMenu(5, inventory);
        smith.getSlot(0).set(new ItemStack(Items.NETHERITE_UPGRADE_SMITHING_TEMPLATE));
        smith.getSlot(1).set(new ItemStack(Items.DIAMOND_SWORD));
        smith.getSlot(2).set(new ItemStack(Items.NETHERITE_INGOT));
        String predicted = item(smith.getSlot(3).getItem());
        smith.getSlot(3).set(new ItemStack(Items.DIAMOND));
        var stone = new StonecutterMenu(5, inventory);
        stone.getSlot(0).set(new ItemStack(Items.STONE, 3));
        if (!stone.clickMenuButton(p, 0)) throw new AssertionError();
        String selection = item(stone.getSlot(1).getItem());
        stone.getSlot(1).set(new ItemStack(Items.STONE_BRICKS));
        stone.quickMoveStack(p, 1);
        var merchant = new MerchantMenu(5, inventory);
        var offers = new MerchantOffers();
        offers.add(new MerchantOffer(new ItemCost(Items.EMERALD, 2), Optional.of(new ItemCost(Items.BOOK, 1)),
            new ItemStack(Items.GLASS, 3), 12, 1, 0));
        merchant.setOffers(offers);
        inventory.setItem(9, new ItemStack(Items.EMERALD, 8));
        inventory.setItem(0, new ItemStack(Items.BOOK, 4));
        merchant.setSelectionHint(0);
        merchant.tryMoveItems(0);
        var pay = List.of(0, 1, 2).stream().map(i -> merchant.getSlot(i).getItem().getCount()).toList();
        var left = List.of(9, 0).stream().map(i -> inventory.getItem(i).getCount()).toList();
        record Menus(List<String> smithing, String stone, int left, List<List<Integer>> trade) {}
        return new Menus(Arrays.asList(predicted, item(smith.getSlot(3).getItem())), selection,
            stone.getSlot(0).getItem().getCount(), List.of(pay, left));
    }

    static Object mining(Minecraft mc, Player p, Sink sink) throws Exception {
        var mode = new MultiPlayerGameMode(mc, sink) {
            @Override public boolean destroyBlock(BlockPos pos) {
                ((Client) mc.level).broken = true;
                return true;
            }
        };
        mc.gameMode = mode;
        p.held = new ItemStack(Items.DIAMOND_PICKAXE);
        sink.drain();
        mode.startDestroyBlock(BlockPos.ZERO, Direction.UP);
        sink.drain();
        p.held = p.held.copyWithCount(2);
        mode.startDestroyBlock(BlockPos.ZERO, Direction.UP);
        var count = sink.drain();
        p.held = p.held.copy();
        p.held.setDamageValue(3);
        mode.startDestroyBlock(BlockPos.ZERO, Direction.UP);
        var damage = sink.drain();
        BlockPos torch = BlockPos.ZERO.east();
        mode.startDestroyBlock(torch, Direction.UP);
        var instant = sink.drain();
        mc.hitResult = new BlockHitResult(Vec3.atCenterOf(torch), Direction.UP, torch, false);
        var attack = Minecraft.class.getDeclaredMethod("continueAttack", boolean.class);
        attack.setAccessible(true);
        attack.invoke(mc, true);
        if (!sink.drain().isEmpty()) throw new AssertionError();
        attack.invoke(mc, false);
        return List.of(count, damage, instant, sink.drain());
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var mc = make(Minecraft.class);
        field(Minecraft.class, "gui").set(mc, make(Window.class));
        // 26.4's onClose first asks the screen for its hovered slot, which reads the mouse and the window.
        field(Minecraft.class, "mouseHandler").set(mc, make(net.minecraft.client.MouseHandler.class));
        field(Minecraft.class, "window").set(mc, make(com.mojang.blaze3d.platform.Window.class));
        field(Minecraft.class, "tutorial").set(mc, new Tutorial(mc, null));
        var sink = make(Sink.class);
        var entry = new SelectableRecipe.SingleInputEntry<StonecutterRecipe>(Ingredient.of(Items.STONE),
            new SelectableRecipe<>(new SlotDisplay.ItemSlotDisplay(Items.STONE_BRICKS), Optional.empty()));
        field(ClientPacketListener.class, "recipes").set(sink,
            new ClientRecipeContainer(Map.of(), new SelectableRecipe.SingleInputSet<>(List.of(entry))));
        var level = make(Client.class);
        level.border = new WorldBorder();
        field(ClientLevel.class, "connection").set(level, sink);
        field(ClientLevel.class, "blockStatePredictionHandler").set(level, new BlockStatePredictionHandler());
        mc.level = level;
        var p = make(Player.class);
        mc.player = p;
        p.setId(7);
        field(net.minecraft.world.entity.player.Player.class, "abilities").set(p, new Abilities());
        field(LocalPlayer.class, "connection").set(p, sink);
        field(Entity.class, "level").set(p, level);
        var inventory = new Inventory(p, new EntityEquipment());
        p.containerMenu = new MerchantMenu(0, inventory);
        var closes = new ArrayList<List<Integer>>();
        // Escape, the inventory mapping and the debug-options interruption all call onClose.
        for (var screen : List.of(make(PauseScreen.class), make(InventoryScreen.class),
                make(CreativeModeInventoryScreen.class), make(CreativeModeInventoryScreen.class),
                make(CreativeModeInventoryScreen.class))) {
            sink.closes = new ArrayList<>();
            field(Screen.class, "minecraft").set(screen, mc);
            if (screen instanceof net.minecraft.client.gui.screens.inventory.AbstractContainerScreen<?>) {
                field(net.minecraft.client.gui.screens.inventory.AbstractContainerScreen.class, "slotGroups")
                    .set(screen, new ArrayList<>());
            }
            if (screen instanceof net.minecraft.client.gui.screens.inventory.AbstractRecipeBookScreen<?>) {
                field(net.minecraft.client.gui.screens.inventory.AbstractRecipeBookScreen.class, "recipeBookComponent")
                    .set(screen, make(net.minecraft.client.gui.screens.recipebook.CraftingRecipeBookComponent.class));
            }
            screen.onClose();
            closes.add(sink.closes);
        }
        var buckets = new ArrayList<String>();
        for (boolean creative : new boolean[]{false, false, true}) {
            p.getAbilities().instabuild = creative;
            buckets.add(item(BucketItem.getEmptySuccessItem(new ItemStack(Items.POWDER_SNOW_BUCKET), p)));
        }
        p.getAbilities().instabuild = false;
        var trace = new java.util.LinkedHashMap<String, Object>();
        trace.put("closes", closes);
        trace.put("buckets", buckets);
        trace.put("menus", menus(p, inventory));
        trace.put("mining", mining(mc, p, sink));
        // Minecraft.tick only calls sendChanges for the player still present after tickEntities.
        var sync = new ArrayList<Boolean>();
        for (int tick = 1; tick <= 21; tick++) {
            if (p.removed == null) p.die();
            if (tick >= 19) sync.add(p.removed == null);
        }
        sync.add(make(Player.class).removed == null);
        trace.put("sync", sync);
        Files.writeString(Path.of(args[0]), new GsonBuilder().serializeNulls().create().toJson(trace));
    }
}
