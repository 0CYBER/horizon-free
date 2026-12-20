package dev.horizonlab.parity;

import com.mojang.blaze3d.platform.InputConstants;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import net.minecraft.client.InputType;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.gui.components.Button;
import net.minecraft.client.gui.components.inventory.SlotWidget;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.AbstractContainerScreen;
import net.minecraft.client.gui.screens.inventory.AbstractRecipeBookScreen;
import net.minecraft.client.gui.screens.inventory.InventoryScreen;
import net.minecraft.client.gui.screens.recipebook.CraftingRecipeBookComponent;
import net.minecraft.client.input.KeyEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.ChestMenu;
import net.minecraft.world.inventory.ContainerInput;
import net.minecraft.world.inventory.Slot;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;

import static dev.horizonlab.parity.VanillaContainerScreenOracle.*;

public final class VanillaTabDropOracle {
    public static final class Inventory extends InventoryScreen {
        Inventory() { super(null); }
        @Override protected void slotClicked(SlotWidget widget, int slotId, int button, ContainerInput input) {
            // Observe the actual screen's action, then apply the throw without a world.
            if (slotId == 9 && input == ContainerInput.THROW) {
                var slot = widget.slot();
                slot.remove(button == 0 ? 1 : slot.getItem().getCount());
            }
        }
    }

    public static void main(String[] args) throws Exception {
        ParityData.init();
        var u = Class.forName("sun.misc.Unsafe");
        Field field = u.getDeclaredField("theUnsafe");
        field.setAccessible(true);
        unsafe = field.get(null);
        allocate = u.getMethod("allocateInstance", Class.class);
        Minecraft shell = alloc(Minecraft.class);
        put(shell, Minecraft.class, "fixerUpper", net.minecraft.util.datafix.DataFixers.getDataFixer());
        var instance = Minecraft.class.getDeclaredField("instance");
        instance.setAccessible(true);
        instance.set(null, shell);
        Options options = new Options(shell, Files.createTempDirectory("tab-drop-opts").toFile());
        put(shell, Minecraft.class, "options", options);
        // 26.4 keys are SDL: Tab is scancode KEY_TAB with keycode 9 (as VanillaChatScreenOracle.key).
        var tab = new KeyEvent(InputConstants.KEY_TAB, 9, 0, false);
        options.keyDrop.setKey(InputConstants.getKey(tab));

        Inventory screen = alloc(Inventory.class);
        put(screen, Screen.class, "minecraft", shell);
        put(screen, AbstractRecipeBookScreen.class, "recipeBookComponent", alloc(CraftingRecipeBookComponent.class));
        var menu = alloc(ChestMenu.class);
        put(menu, AbstractContainerMenu.class, "carried", ItemStack.EMPTY);
        put(screen, AbstractContainerScreen.class, "menu", menu);
        var contents = new SimpleContainer(1);
        contents.setItem(0, new ItemStack(Items.STICK, 3));
        Slot hovered = new Slot(contents, 0, 8, 18, Slot.Section.CONTAINER);
        hovered.index = 9;
        // 26.4 has no hoveredSlot field: getHoveredSlot asks the slot widgets under the mouse.
        put(shell, Minecraft.class, "lastInputType", InputType.MOUSE);
        var mouse = alloc(FakeMouse.class);
        put(shell, Minecraft.class, "mouseHandler", mouse);
        var children = new ArrayList<net.minecraft.client.gui.components.events.GuiEventListener>();
        put(screen, Screen.class, "children", children);
        put(screen, Screen.class, "narratables", new ArrayList<>());
        put(screen, Screen.class, "renderables", new ArrayList<>());
        put(screen, AbstractContainerScreen.class, "slotGroups", new ArrayList<>());
        var setWidgets = AbstractContainerScreen.class.getDeclaredMethod("setSlotWidgets", java.util.List.class);
        setWidgets.setAccessible(true);
        setWidgets.invoke(screen, java.util.List.of(new SlotWidget(hovered, shell, 0, 0, 0, SlotWidget.defaultTooltip(shell))));
        mouse.x = hovered.x + 8;
        mouse.y = hovered.y + 8;
        var first = Button.builder(Component.literal("first"), b -> {}).bounds(10, 10, 40, 20).build();
        var second = Button.builder(Component.literal("second"), b -> {}).bounds(80, 10, 40, 20).build();
        // init adds the slot widgets (updateSlotWidgets) before the screen's own buttons.
        children.addAll(java.util.List.of(first, second));

        try (var out = Files.newBufferedWriter(Path.of(args[0]))) {
            screen.keyPressed(tab);
            out.write((screen.getFocused() == first) + " " + contents.getItem(0).getCount() + "\n");
            screen.keyPressed(new KeyEvent(InputConstants.KEY_TAB, 9, InputConstants.MOD_CONTROL, false));
            out.write((screen.getFocused() == second) + " " + contents.getItem(0).getCount() + "\n");
        }
        System.exit(0);
    }
}
